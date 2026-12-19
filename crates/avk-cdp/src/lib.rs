//! `avk-cdp` — Native async Rust Chrome DevTools Protocol client (zero Win32).
//!
//! Talks exclusively to loopback `127.0.0.1:<port>` via lightweight HTTP/1.1 + WebSocket.
//! Supports tab/cookie/cache/storage editing, identity & Client Hints overrides,
//! font JS shield injection, non-stealing Agent input & screenshot capture,
//! real-time Fetch response/page replacement, semantic freeze/thaw state transfer,
//! smooth Fitts' law / Bezier human-paced input, AI Markdown & structured-data extraction,
//! smart waits, WebMCP bridge, forensic site mirror, and visual pixel diff.

pub mod axtree;
pub mod bidi;
pub mod extract;
pub mod human_input;
pub mod mirror;

pub use axtree::*;
pub use bidi::*;
pub use extract::*;
pub use human_input::*;
pub use mirror::*;

use avk_core::error::{AvkError, Result};
use avk_core::identity_js::{build_identity_preload_js, derive_client_hints};
use avk_core::model::*;
use avk_core::pumen::wildcard_match;
use base64::Engine;
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, oneshot, Mutex, RwLock};
use tokio_tungstenite::tungstenite::Message;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdpTargetInfo {
    pub id: String,
    #[serde(rename = "type")]
    pub target_type: String,
    pub title: String,
    pub url: String,
    #[serde(rename = "webSocketDebuggerUrl")]
    pub ws_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdpVersionInfo {
    #[serde(rename = "Browser")]
    pub browser: Option<String>,
    #[serde(rename = "Protocol-Version")]
    pub protocol_version: Option<String>,
    #[serde(rename = "User-Agent")]
    pub user_agent: Option<String>,
    #[serde(rename = "webSocketDebuggerUrl")]
    pub ws_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdpEvent {
    pub method: String,
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheEntryInfo {
    pub url: String,
    pub method: String,
    pub status: u16,
    pub status_text: String,
    pub response_type: String,
    pub content_type: String,
    pub response_time: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheStorageInfo {
    pub cache_id: String,
    pub cache_name: String,
    pub security_origin: String,
    pub entry_count: usize,
    pub entries: Vec<CacheEntryInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexedDbObjectStoreInfo {
    pub name: String,
    pub key_path: Option<Value>,
    pub auto_increment: bool,
    pub indexes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexedDbInfo {
    pub name: String,
    pub version: u64,
    pub security_origin: String,
    pub object_stores: Vec<IndexedDbObjectStoreInfo>,
}

/// Minimal loopback HTTP/1.1 helper for `127.0.0.1:<port>/json/*` (zero heavy HTTP deps).
/// Respects `Content-Length` and `Transfer-Encoding: chunked` without waiting for EOF on
/// Chromium's persistent keep-alive HTTP/1.1 sockets.
async fn loopback_http(port: u16, method: &str, path: &str) -> Result<String> {
    let addr = format!("127.0.0.1:{port}");
    let mut stream = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(&addr))
        .await
        .map_err(|_| AvkError::Runtime(format!("CDP port {port} connect timeout")))??;

    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await?;
    stream.flush().await?;

    let mut raw = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                return Err(AvkError::Runtime("CDP socket closed before HTTP headers".into()));
            }
            raw.extend_from_slice(&tmp[..n]);
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                return Ok(pos);
            }
            if raw.len() > 256 * 1024 {
                return Err(AvkError::Runtime("CDP HTTP headers too large".into()));
            }
        }
    })
    .await
    .map_err(|_| AvkError::Runtime(format!("CDP port {port} header read timeout")))??;

    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for line in head.split("\r\n").skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("Content-Length") {
                content_length = v.trim().parse::<usize>().ok();
            } else if k.trim().eq_ignore_ascii_case("Transfer-Encoding")
                && v.to_lowercase().contains("chunked")
            {
                chunked = true;
            }
        }
    }

    let mut body = raw[header_end + 4..].to_vec();
    if let Some(expected) = content_length {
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
        Ok(String::from_utf8_lossy(&body).to_string())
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
        Ok(decode_chunked(&String::from_utf8_lossy(&body)))
    } else {
        let _ = tokio::time::timeout(Duration::from_millis(500), stream.read_to_end(&mut body)).await;
        Ok(String::from_utf8_lossy(&body).to_string())
    }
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

/// Wait until a Chromium CDP port responds on `/json/version`.
pub async fn wait_for_cdp(port: u16, timeout: Duration) -> Result<CdpVersionInfo> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Ok(ver) = get_version(port).await {
            return Ok(ver);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(AvkError::Runtime(format!(
                "timed out waiting for CDP on 127.0.0.1:{port}"
            )));
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

pub async fn get_version(port: u16) -> Result<CdpVersionInfo> {
    let body = loopback_http(port, "GET", "/json/version").await?;
    Ok(serde_json::from_str(&body)?)
}

pub async fn list_targets(port: u16) -> Result<Vec<CdpTargetInfo>> {
    let body = loopback_http(port, "GET", "/json/list").await?;
    Ok(serde_json::from_str(&body)?)
}

pub async fn list_page_tabs(port: u16) -> Result<Vec<CdpTargetInfo>> {
    let all = list_targets(port).await?;
    Ok(all
        .into_iter()
        .filter(|t| t.target_type == "page")
        .collect())
}

pub async fn open_tab(port: u16, url: &str) -> Result<CdpTargetInfo> {
    let encoded = percent_encode_url_query(url);
    // Modern Chromium accepts PUT /json/new?<url>, fallback to GET if older.
    let path = if url.is_empty() {
        "/json/new".to_string()
    } else {
        format!("/json/new?{encoded}")
    };
    let body = match loopback_http(port, "PUT", &path).await {
        Ok(b) if b.trim_start().starts_with('{') => b,
        _ => loopback_http(port, "GET", &path).await?,
    };
    Ok(serde_json::from_str(&body)?)
}

pub async fn close_tab(port: u16, target_id: &str) -> Result<String> {
    loopback_http(port, "GET", &format!("/json/close/{target_id}")).await
}

pub async fn activate_tab(port: u16, target_id: &str) -> Result<String> {
    loopback_http(port, "GET", &format!("/json/activate/{target_id}")).await
}

fn percent_encode_url_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'~'
            | b':'
            | b'/'
            | b'?'
            | b'='
            | b'&'
            | b'#'
            | b'%' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Active multiplexed WebSocket session to a CDP target (browser or page).
pub struct CdpSession {
    next_id: AtomicU64,
    tx: Mutex<
        futures_util::stream::SplitSink<
            tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
            Message,
        >,
    >,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>>,
    events_tx: broadcast::Sender<CdpEvent>,
    last_mouse_x: AtomicU64,
    last_mouse_y: AtomicU64,
    _reader_task: tokio::task::JoinHandle<()>,
}

impl CdpSession {
    pub async fn connect(ws_url: &str) -> Result<Self> {
        let (ws, _) = tokio::time::timeout(
            Duration::from_secs(5),
            tokio_tungstenite::connect_async(ws_url),
        )
        .await
        .map_err(|_| AvkError::Runtime(format!("CDP WebSocket timeout: {ws_url}")))?
        .map_err(|e| AvkError::Runtime(format!("CDP WebSocket error: {e}")))?;

        let (sink, mut stream) = ws.split();
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (events_tx, _) = broadcast::channel(256);

        let pending_clone = pending.clone();
        let events_clone = events_tx.clone();
        let reader_task = tokio::spawn(async move {
            while let Some(Ok(msg)) = stream.next().await {
                let text = match msg {
                    Message::Text(t) => t.to_string(),
                    Message::Close(_) => break,
                    _ => continue,
                };
                let val: Value = match serde_json::from_str(&text) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                if let Some(id) = val.get("id").and_then(|v| v.as_u64()) {
                    let tx = pending_clone.lock().await.remove(&id);
                    if let Some(tx) = tx {
                        if let Some(err) = val.get("error") {
                            let _ = tx.send(Err(AvkError::Runtime(format!("CDP error: {err}"))));
                        } else {
                            let _ = tx.send(Ok(val.get("result").cloned().unwrap_or(json!({}))));
                        }
                    }
                } else if let Some(method) = val.get("method").and_then(|v| v.as_str()) {
                    let _ = events_clone.send(CdpEvent {
                        method: method.to_string(),
                        params: val.get("params").cloned().unwrap_or(json!({})),
                    });
                }
            }
            // Drain any remaining waiters on close
            let mut map = pending_clone.lock().await;
            for (_, tx) in map.drain() {
                let _ = tx.send(Err(AvkError::Runtime("CDP session closed".into())));
            }
        });

        Ok(Self {
            next_id: AtomicU64::new(1),
            tx: Mutex::new(sink),
            pending,
            events_tx,
            last_mouse_x: AtomicU64::new(0.0_f64.to_bits()),
            last_mouse_y: AtomicU64::new(0.0_f64.to_bits()),
            _reader_task: reader_task,
        })
    }

    pub(crate) fn last_mouse_pos(&self) -> (f64, f64) {
        (
            f64::from_bits(self.last_mouse_x.load(Ordering::Relaxed)),
            f64::from_bits(self.last_mouse_y.load(Ordering::Relaxed)),
        )
    }

    pub(crate) fn set_last_mouse_pos(&self, x: f64, y: f64) {
        if x.is_finite() && y.is_finite() {
            self.last_mouse_x.store(x.to_bits(), Ordering::Relaxed);
            self.last_mouse_y.store(y.to_bits(), Ordering::Relaxed);
        }
    }

    pub async fn connect_first_page(port: u16) -> Result<Self> {
        let tabs = list_page_tabs(port).await?;
        let tab = tabs
            .into_iter()
            .find(|t| t.ws_url.is_some())
            .ok_or_else(|| AvkError::NotFound(format!("no page target on CDP port {port}")))?;
        Self::connect(tab.ws_url.as_deref().unwrap()).await
    }

    pub async fn connect_tab(port: u16, tab_id: Option<&str>) -> Result<Self> {
        let tabs = list_page_tabs(port).await?;
        let tab = if let Some(tid) = tab_id {
            tabs.into_iter().find(|t| t.id == tid && t.ws_url.is_some())
        } else {
            tabs.into_iter().find(|t| t.ws_url.is_some())
        }
        .ok_or_else(|| AvkError::NotFound(format!("page target not found on port {port}")))?;
        Self::connect(tab.ws_url.as_deref().unwrap()).await
    }

    pub fn subscribe(&self) -> broadcast::Receiver<CdpEvent> {
        self.events_tx.subscribe()
    }

    pub async fn send(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);

        let payload = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        {
            let mut sink = self.tx.lock().await;
            sink.send(Message::Text(payload.to_string().into()))
                .await
                .map_err(|e| AvkError::Runtime(format!("CDP send failed: {e}")))?;
        }

        tokio::time::timeout(Duration::from_secs(15), rx)
            .await
            .map_err(|_| AvkError::Runtime(format!("CDP timeout waiting for {method}")))?
            .map_err(|_| AvkError::Runtime(format!("CDP channel dropped for {method}")))?
    }

    // ─── High-Level Editing & Governance ────────────────────────────────────

    pub async fn navigate(&self, url: &str) -> Result<Value> {
        let _ = self.send("Page.enable", json!({})).await;
        self.send("Page.navigate", json!({ "url": url })).await
    }

    /// Bring this session's tab/target to the front via CDP `Page.bringToFront`.
    pub async fn activate_tab(&self) -> Result<()> {
        let _ = self.send("Page.enable", json!({})).await;
        let _ = self.send("Page.bringToFront", json!({})).await?;
        Ok(())
    }

    pub async fn eval_js(&self, expression: &str) -> Result<Value> {
        let res = self
            .send(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true
                }),
            )
            .await?;
        if let Some(ex) = res.get("exceptionDetails") {
            return Err(AvkError::Runtime(format!("JS exception: {ex}")));
        }
        Ok(res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    pub async fn get_all_cookies(&self) -> Result<Vec<Value>> {
        let _ = self.send("Network.enable", json!({})).await;
        let res = self.send("Network.getAllCookies", json!({})).await?;
        Ok(res
            .get("cookies")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default())
    }

    pub async fn set_cookie(&self, cookie: Value) -> Result<Value> {
        let _ = self.send("Network.enable", json!({})).await;
        self.send("Network.setCookie", cookie).await
    }

    pub async fn set_cookies(&self, cookies: Vec<Value>) -> Result<usize> {
        let _ = self.send("Network.enable", json!({})).await;
        let mut ok = 0usize;
        for c in cookies {
            if self.send("Network.setCookie", c).await.is_ok() {
                ok += 1;
            }
        }
        Ok(ok)
    }

    pub async fn delete_cookies(&self, name: &str, domain: Option<&str>, url: Option<&str>) -> Result<()> {
        let _ = self.send("Network.enable", json!({})).await;
        let mut params = json!({ "name": name });
        if let Some(d) = domain {
            params["domain"] = json!(d);
        }
        if let Some(u) = url {
            params["url"] = json!(u);
        }
        let _ = self.send("Network.deleteCookies", params).await?;
        Ok(())
    }

    pub async fn clear_cache(&self) -> Result<()> {
        let _ = self.send("Network.enable", json!({})).await;
        let _ = self.send("Network.clearBrowserCache", json!({})).await?;
        Ok(())
    }

    pub async fn clear_storage_for_origin(&self, origin: &str, types: &str) -> Result<()> {
        let _ = self
            .send(
                "Storage.clearDataForOrigin",
                json!({ "origin": origin, "storageTypes": types }),
            )
            .await?;
        Ok(())
    }

    /// Granularly clear browser cookies, HTTP cache, and/or origin storage
    /// (`local_storage,session_storage,indexeddb,cache_storage,websql,service_workers`),
    /// with graceful JS fallback (`localStorage.clear(); sessionStorage.clear()`) when CDP
    /// `Storage.clearDataForOrigin` is unavailable or fails.
    pub async fn clear_browsing_data(
        &self,
        clear_cookies: bool,
        clear_cache: bool,
        clear_storage: bool,
        origin: Option<&str>,
    ) -> Result<Value> {
        let mut cookies_cleared = false;
        let mut cache_cleared = false;
        let mut storage_cleared = false;

        if clear_cookies || clear_cache {
            let _ = self.send("Network.enable", json!({})).await;
        }

        if clear_cookies {
            self.send("Network.clearBrowserCookies", json!({})).await?;
            cookies_cleared = true;
        }

        if clear_cache {
            self.send("Network.clearBrowserCache", json!({})).await?;
            cache_cleared = true;
        }

        let mut resolved_origin: Option<String> = origin
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        if clear_storage {
            if resolved_origin.is_none() {
                if let Ok(val) = self
                    .eval_js(
                        "typeof location !== 'undefined' && location.origin ? location.origin : ''",
                    )
                    .await
                {
                    if let Some(s) = val.as_str() {
                        let trimmed = s.trim();
                        if !trimmed.is_empty() && trimmed != "null" {
                            resolved_origin = Some(trimmed.to_string());
                        }
                    }
                }
            }

            const STORAGE_TYPES: &str =
                "local_storage,session_storage,indexeddb,cache_storage,websql,service_workers";

            let mut cdp_cleared = false;
            if let Some(ref orig) = resolved_origin {
                if self
                    .send(
                        "Storage.clearDataForOrigin",
                        json!({
                            "origin": orig,
                            "storageTypes": STORAGE_TYPES
                        }),
                    )
                    .await
                    .is_ok()
                {
                    cdp_cleared = true;
                    storage_cleared = true;
                }
            }

            if !cdp_cleared {
                let fallback = self
                    .eval_js(
                        r#"(() => {
  let cleared = false;
  try { if (typeof localStorage !== 'undefined') { localStorage.clear(); cleared = true; } } catch (_) {}
  try { if (typeof sessionStorage !== 'undefined') { sessionStorage.clear(); cleared = true; } } catch (_) {}
  return cleared;
})()"#,
                    )
                    .await;
                if let Ok(val) = fallback {
                    storage_cleared = val.as_bool().unwrap_or(true);
                }
            }
        }

        Ok(json!({
            "cookies_cleared": cookies_cleared,
            "cache_cleared": cache_cleared,
            "storage_cleared": storage_cleared,
            "origin": resolved_origin
        }))
    }

    pub async fn get_storage(&self) -> Result<OriginStorage> {
        let val = self
            .eval_js(
                r#"(() => {
  const ls = {}, ss = {};
  try { for (let i = 0; i < localStorage.length; i++) { const k = localStorage.key(i); ls[k] = localStorage.getItem(k); } } catch (_) {}
  try { for (let i = 0; i < sessionStorage.length; i++) { const k = sessionStorage.key(i); ss[k] = sessionStorage.getItem(k); } } catch (_) {}
  return { origin: location.origin, local_storage: ls, session_storage: ss };
})()"#,
            )
            .await?;
        Ok(serde_json::from_value(val).unwrap_or(OriginStorage {
            origin: String::new(),
            local_storage: BTreeMap::new(),
            session_storage: BTreeMap::new(),
        }))
    }

    pub async fn set_storage_item(&self, kind: &str, key: &str, value: &str) -> Result<()> {
        let target = if kind == "session" {
            "sessionStorage"
        } else {
            "localStorage"
        };
        let k = serde_json::to_string(key)?;
        let v = serde_json::to_string(value)?;
        let _ = self.eval_js(&format!("{target}.setItem({k}, {v})")).await?;
        Ok(())
    }

    /// Apply identity governance (UA + synchronized Client Hints, timezone, locale, viewport,
    /// font JS shield, hardware & user preload scripts) both on future documents and current doc.
    pub async fn apply_identity(&self, identity: &IdentityComponent, extra_scripts: &[String]) -> Result<()> {
        let _ = self.send("Page.enable", json!({})).await;
        let _ = self.send("Network.enable", json!({})).await;

        if let Some(ua) = &identity.user_agent {
            if !ua.trim().is_empty() {
                let mut params = json!({ "userAgent": ua });
                if let Some(lang) = &identity.accept_language {
                    params["acceptLanguage"] = json!(lang);
                }
                if let Some(plat) = &identity.platform {
                    params["platform"] = json!(plat);
                }
                if identity.sync_client_hints {
                    if let Some(ch) = derive_client_hints(identity) {
                        params["userAgentMetadata"] = json!({
                            "brands": ch.brands,
                            "fullVersionList": ch.full_version_list,
                            "platform": ch.platform,
                            "platformVersion": ch.platform_version,
                            "architecture": ch.architecture,
                            "model": ch.model,
                            "mobile": ch.mobile,
                        });
                    }
                }
                let _ = self
                    .send("Network.setUserAgentOverride", params)
                    .await;
            }
        }

        if let Some(tz) = &identity.timezone {
            if !tz.trim().is_empty() {
                let _ = self
                    .send("Emulation.setTimezoneOverride", json!({ "timezoneId": tz }))
                    .await;
            }
        }

        if let Some(loc) = &identity.locale {
            if !loc.trim().is_empty() {
                let _ = self
                    .send("Emulation.setLocaleOverride", json!({ "locale": loc }))
                    .await;
            }
        }

        if let (Some(w), Some(h)) = (identity.viewport_width, identity.viewport_height) {
            let _ = self
                .send(
                    "Emulation.setDeviceMetricsOverride",
                    json!({
                        "width": w,
                        "height": h,
                        "deviceScaleFactor": identity.device_scale_factor.unwrap_or(1.0),
                        "mobile": identity.is_mobile,
                    }),
                )
                .await;
        }

        if let Some(geo) = &identity.geolocation {
            let _ = self
                .send(
                    "Emulation.setGeolocationOverride",
                    json!({
                        "latitude": geo.latitude,
                        "longitude": geo.longitude,
                        "accuracy": geo.accuracy,
                    }),
                )
                .await;
        }

        if !identity.extra_headers.is_empty() {
            let _ = self
                .send(
                    "Network.setExtraHTTPHeaders",
                    json!({ "headers": identity.extra_headers }),
                )
                .await;
        }

        if let Some(id_js) = build_identity_preload_js(identity) {
            let _ = self
                .send(
                    "Page.addScriptToEvaluateOnNewDocument",
                    json!({ "source": id_js }),
                )
                .await;
            let _ = self.eval_js(&id_js).await;
        }

        for script in extra_scripts {
            if !script.trim().is_empty() {
                let _ = self
                    .send(
                        "Page.addScriptToEvaluateOnNewDocument",
                        json!({ "source": script }),
                    )
                    .await;
                let _ = self.eval_js(script).await;
            }
        }

        Ok(())
    }

    /// Replace the active page's HTML content live (Geek debugging).
    pub async fn replace_page_content(&self, html: &str) -> Result<()> {
        let _ = self.send("Page.enable", json!({})).await;
        let tree = self.send("Page.getFrameTree", json!({})).await?;
        let frame_id = tree
            .pointer("/frameTree/frame/id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| AvkError::Runtime("unable to resolve main frame id".into()))?;
        let _ = self
            .send(
                "Page.setDocumentContent",
                json!({ "frameId": frame_id, "html": html }),
            )
            .await?;
        Ok(())
    }

    /// Capture screenshot as base64 PNG/JPEG (works cleanly on Headless AND AgentHeaded offscreen!).
    pub async fn capture_screenshot(&self, format: &str, full_page: bool) -> Result<String> {
        let fmt = if format == "jpeg" { "jpeg" } else { "png" };
        let res = self
            .send(
                "Page.captureScreenshot",
                json!({
                    "format": fmt,
                    "captureBeyondViewport": full_page,
                }),
            )
            .await?;
        res.get("data")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| AvkError::Runtime("screenshot response missing data".into()))
    }

    // ─── Non-Stealing Agent Input Dispatch ──────────────────────────────────

    pub async fn dispatch_click(&self, x: f64, y: f64, button: &str) -> Result<()> {
        let btn = match button {
            "right" => "right",
            "middle" => "middle",
            _ => "left",
        };
        self.send(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseMoved", "x": x, "y": y }),
        )
        .await?;
        self.send(
            "Input.dispatchMouseEvent",
            json!({ "type": "mousePressed", "x": x, "y": y, "button": btn, "clickCount": 1 }),
        )
        .await?;
        self.send(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseReleased", "x": x, "y": y, "button": btn, "clickCount": 1 }),
        )
        .await?;
        self.set_last_mouse_pos(x, y);
        Ok(())
    }

    pub async fn dispatch_type_text(&self, text: &str) -> Result<()> {
        let _ = self
            .send("Input.insertText", json!({ "text": text }))
            .await?;
        Ok(())
    }

    pub async fn dispatch_key(&self, key: &str) -> Result<()> {
        let _ = self
            .send("Input.dispatchKeyEvent", json!({ "type": "keyDown", "key": key }))
            .await?;
        let _ = self
            .send("Input.dispatchKeyEvent", json!({ "type": "keyUp", "key": key }))
            .await?;
        Ok(())
    }

    pub async fn dispatch_scroll(&self, x: f64, y: f64, delta_x: f64, delta_y: f64) -> Result<()> {
        let _ = self
            .send(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": delta_x, "deltaY": delta_y }),
            )
            .await?;
        Ok(())
    }

    /// Verify live browser identity properties against an expected `IdentityComponent`.
    pub async fn verify_identity(
        &self,
        expected: &IdentityComponent,
    ) -> Result<IdentityVerificationReport> {
        verify_identity(self, expected).await
    }

    /// Capture a compact AI-Agent DOM snapshot with deterministic `data-avk-ref` handles.
    pub async fn capture_dom_snapshot(&self, max_nodes: usize) -> Result<DomPageSnapshot> {
        capture_dom_snapshot(self, max_nodes).await
    }

    /// Locate an element by `data-avk-ref` or CSS selector and perform a non-stealing CDP action.
    pub async fn agent_act_by_ref(
        &self,
        ref_id_or_selector: &str,
        action: &str,
        text: Option<&str>,
    ) -> Result<Value> {
        agent_act_by_ref(self, ref_id_or_selector, action, text).await
    }

    // ─── Real Cache Storage, IndexedDB, HAR 1.2 & Agent Super-Controls ──────

    /// Inspect live browser Cache Storage entries via CDP `CacheStorage.requestCacheNames` +
    /// `CacheStorage.requestEntries`, with graceful `Runtime.evaluate` fallback (`caches.keys()`
    /// + `cache.keys()`) when `security_origin` is empty or the CDP CacheStorage domain returns empty.
    pub async fn list_cache_storages(&self, security_origin: &str) -> Result<Vec<CacheStorageInfo>> {
        let mut origin = security_origin.trim().to_string();
        if origin.is_empty() {
            if let Ok(v) = self
                .eval_js("typeof location !== 'undefined' && location.origin ? location.origin : ''")
                .await
            {
                if let Some(s) = v.as_str() {
                    origin = s.trim().to_string();
                }
            }
        }

        if !origin.is_empty() && origin != "null" {
            if let Ok(names_res) = self
                .send(
                    "CacheStorage.requestCacheNames",
                    json!({ "securityOrigin": origin }),
                )
                .await
            {
                if let Some(caches_arr) = names_res.get("caches").and_then(|v| v.as_array()) {
                    if !caches_arr.is_empty() {
                        let mut out = Vec::with_capacity(caches_arr.len());
                        for item in caches_arr {
                            let cache_id = item
                                .get("cacheId")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let cache_name = item
                                .get("cacheName")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let sec_origin = item
                                .get("securityOrigin")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.is_empty())
                                .unwrap_or(&origin)
                                .to_string();
                            if cache_id.is_empty() {
                                continue;
                            }
                            let entries_res = self
                                .send(
                                    "CacheStorage.requestEntries",
                                    json!({
                                        "cacheId": cache_id,
                                        "skipCount": 0,
                                        "pageSize": 200
                                    }),
                                )
                                .await
                                .unwrap_or_else(|_| json!({}));

                            let mut entries = Vec::new();
                            if let Some(arr) = entries_res
                                .get("cacheDataEntries")
                                .and_then(|v| v.as_array())
                            {
                                for e in arr {
                                    let content_type = e
                                        .get("responseHeaders")
                                        .and_then(|v| v.as_array())
                                        .and_then(|hdrs| {
                                            hdrs.iter().find_map(|h| {
                                                let n = h.get("name").and_then(|x| x.as_str())?;
                                                if n.eq_ignore_ascii_case("content-type") {
                                                    h.get("value")
                                                        .and_then(|x| x.as_str())
                                                        .map(|s| s.to_string())
                                                } else {
                                                    None
                                                }
                                            })
                                        })
                                        .unwrap_or_default();
                                    entries.push(CacheEntryInfo {
                                        url: e
                                            .get("requestURL")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("")
                                            .to_string(),
                                        method: e
                                            .get("requestMethod")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("GET")
                                            .to_string(),
                                        status: e
                                            .get("responseStatus")
                                            .and_then(|v| v.as_u64())
                                            .unwrap_or(200)
                                            as u16,
                                        status_text: e
                                            .get("responseStatusText")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("")
                                            .to_string(),
                                        response_type: e
                                            .get("responseType")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("basic")
                                            .to_string(),
                                        content_type,
                                        response_time: e
                                            .get("responseTime")
                                            .and_then(|v| v.as_f64()),
                                    });
                                }
                            }
                            let entry_count = entries_res
                                .get("returnCount")
                                .and_then(|v| v.as_u64())
                                .map(|n| n as usize)
                                .unwrap_or(entries.len())
                                .max(entries.len());
                            out.push(CacheStorageInfo {
                                cache_id,
                                cache_name,
                                security_origin: sec_origin,
                                entry_count,
                                entries,
                            });
                        }
                        if !out.is_empty() {
                            return Ok(out);
                        }
                    }
                }
            }
        }

        // Graceful JS fallback via window.caches (deriving origin from location.origin)
        let js = r#"(async () => {
  const origin = (typeof location !== 'undefined' && location.origin) ? location.origin : '';
  if (typeof caches === 'undefined' || typeof caches.keys !== 'function') {
    return [];
  }
  try {
    const names = await caches.keys();
    const out = [];
    for (const name of names) {
      const cache = await caches.open(name);
      const reqs = await cache.keys();
      const entries = [];
      for (const req of reqs.slice(0, 200)) {
        let status = 200, statusText = '', responseType = 'basic', contentType = '';
        try {
          const resp = await cache.match(req);
          if (resp) {
            status = resp.status || 200;
            statusText = resp.statusText || '';
            responseType = resp.type || 'basic';
            contentType = resp.headers ? (resp.headers.get('content-type') || '') : '';
          }
        } catch (_) {}
        entries.push({
          url: req.url || '',
          method: req.method || 'GET',
          status,
          status_text: statusText,
          response_type: responseType,
          content_type: contentType,
          response_time: null
        });
      }
      out.push({
        cache_id: origin + '|' + name,
        cache_name: name,
        security_origin: origin,
        entry_count: reqs.length,
        entries
      });
    }
    return out;
  } catch (_) {
    return [];
  }
})()"#;
        let val = self.eval_js(js).await.unwrap_or_else(|_| json!([]));
        Ok(serde_json::from_value(val).unwrap_or_default())
    }

    /// Inject or replace a cached response inside the browser's live Cache Storage and verify retrieval.
    pub async fn put_cache_entry(
        &self,
        cache_name: &str,
        url: &str,
        status: u16,
        content_type: &str,
        body: &str,
    ) -> Result<Value> {
        if cache_name.trim().is_empty() {
            return Err(AvkError::InvalidArg("cache_name must not be empty".into()));
        }
        if url.trim().is_empty() {
            return Err(AvkError::InvalidArg("url must not be empty".into()));
        }
        if !(200..=599).contains(&status) {
            return Err(AvkError::InvalidArg(format!(
                "invalid HTTP cache response status {status}: expected 200..=599"
            )));
        }
        let ct = if content_type.trim().is_empty() {
            "text/plain; charset=utf-8"
        } else {
            content_type
        };
        let name_j = serde_json::to_string(cache_name)?;
        let url_j = serde_json::to_string(url)?;
        let ct_j = serde_json::to_string(ct)?;
        let body_j = serde_json::to_string(body)?;

        let js = format!(
            r#"(async () => {{
  if (typeof caches === 'undefined') {{
    throw new Error('CacheStorage API is unavailable in this origin');
  }}
  const cacheName = {name_j};
  const targetUrl = {url_j};
  const statusCode = {status};
  const contentType = {ct_j};
  const bodyText = {body_j};
  const cache = await caches.open(cacheName);
  const resp = new Response(bodyText, {{
    status: statusCode,
    headers: {{ 'Content-Type': contentType }}
  }});
  await cache.put(targetUrl, resp);
  const matched = await cache.match(targetUrl);
  if (!matched) {{
    throw new Error('CacheStorage put succeeded but verification match returned undefined');
  }}
  const verifiedText = await matched.text();
  return {{
    ok: true,
    verified: verifiedText === bodyText,
    cache_name: cacheName,
    url: matched.url || targetUrl,
    status: matched.status,
    content_type: matched.headers ? (matched.headers.get('content-type') || contentType) : contentType,
    body_bytes: verifiedText.length,
    origin: (typeof location !== 'undefined' && location.origin) ? location.origin : ''
  }};
}})()"#
        );
        self.eval_js(&js).await
    }

    /// Delete a specific URL entry from a named Cache Storage.
    pub async fn delete_cache_entry(&self, cache_name: &str, url: &str) -> Result<bool> {
        if cache_name.trim().is_empty() {
            return Err(AvkError::InvalidArg("cache_name must not be empty".into()));
        }
        if url.trim().is_empty() {
            return Err(AvkError::InvalidArg("url must not be empty".into()));
        }
        let name_j = serde_json::to_string(cache_name)?;
        let url_j = serde_json::to_string(url)?;
        let js = format!(
            r#"(async () => {{
  if (typeof caches === 'undefined') return false;
  const cache = await caches.open({name_j});
  return Boolean(await cache.delete({url_j}));
}})()"#
        );
        let val = self.eval_js(&js).await?;
        Ok(val.as_bool().unwrap_or(false))
    }

    /// Inspect live IndexedDB databases and object stores via CDP `IndexedDB.requestDatabaseNames`
    /// + `IndexedDB.requestDatabase`, falling back to `indexedDB.databases()` when needed.
    pub async fn list_indexed_db(&self, security_origin: &str) -> Result<Vec<IndexedDbInfo>> {
        let mut origin = security_origin.trim().to_string();
        if origin.is_empty() {
            if let Ok(v) = self
                .eval_js("typeof location !== 'undefined' && location.origin ? location.origin : ''")
                .await
            {
                if let Some(s) = v.as_str() {
                    origin = s.trim().to_string();
                }
            }
        }

        if !origin.is_empty() && origin != "null" {
            let _ = self.send("IndexedDB.enable", json!({})).await;
            if let Ok(names_res) = self
                .send(
                    "IndexedDB.requestDatabaseNames",
                    json!({ "securityOrigin": origin }),
                )
                .await
            {
                if let Some(names_arr) = names_res.get("databaseNames").and_then(|v| v.as_array()) {
                    if !names_arr.is_empty() {
                        let mut out = Vec::with_capacity(names_arr.len());
                        for name_val in names_arr {
                            let Some(db_name) = name_val.as_str() else {
                                continue;
                            };
                            let db_res = self
                                .send(
                                    "IndexedDB.requestDatabase",
                                    json!({
                                        "securityOrigin": origin,
                                        "databaseName": db_name
                                    }),
                                )
                                .await
                                .unwrap_or_else(|_| json!({}));

                            let db_obj = db_res.get("databaseWithObjectStores");
                            let version = db_obj
                                .and_then(|d| d.get("version"))
                                .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f as u64)))
                                .unwrap_or(0);
                            let mut stores = Vec::new();
                            if let Some(store_arr) = db_obj
                                .and_then(|d| d.get("objectStores"))
                                .and_then(|v| v.as_array())
                            {
                                for st in store_arr {
                                    let sname = st
                                        .get("name")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string();
                                    let key_path = st.get("keyPath").cloned();
                                    let auto_increment = st
                                        .get("autoIncrement")
                                        .and_then(|v| v.as_bool())
                                        .unwrap_or(false);
                                    let indexes = st
                                        .get("indexes")
                                        .and_then(|v| v.as_array())
                                        .map(|arr| {
                                            arr.iter()
                                                .filter_map(|ix| {
                                                    ix.get("name")
                                                        .and_then(|v| v.as_str())
                                                        .map(|s| s.to_string())
                                                })
                                                .collect()
                                        })
                                        .unwrap_or_default();
                                    stores.push(IndexedDbObjectStoreInfo {
                                        name: sname,
                                        key_path,
                                        auto_increment,
                                        indexes,
                                    });
                                }
                            }
                            out.push(IndexedDbInfo {
                                name: db_name.to_string(),
                                version,
                                security_origin: origin.clone(),
                                object_stores: stores,
                            });
                        }
                        if !out.is_empty() {
                            return Ok(out);
                        }
                    }
                }
            }
        }

        // JS fallback via indexedDB.databases()
        let js = r#"(async () => {
  const origin = (typeof location !== 'undefined' && location.origin) ? location.origin : '';
  if (typeof indexedDB === 'undefined' || typeof indexedDB.databases !== 'function') {
    return [];
  }
  try {
    const dbs = await indexedDB.databases();
    const out = [];
    for (const info of dbs) {
      if (!info || !info.name) continue;
      const stores = await new Promise((resolve) => {
        let done = false;
        const finish = (v) => { if (!done) { done = true; resolve(v); } };
        const timer = setTimeout(() => finish([]), 1500);
        try {
          const req = indexedDB.open(info.name);
          req.onsuccess = () => {
            clearTimeout(timer);
            try {
              const db = req.result;
              const list = [];
              const names = Array.from(db.objectStoreNames || []);
              if (names.length > 0) {
                try {
                  const tx = db.transaction(names, 'readonly');
                  for (const sname of names) {
                    const st = tx.objectStore(sname);
                    list.push({
                      name: sname,
                      key_path: st.keyPath ?? null,
                      auto_increment: Boolean(st.autoIncrement),
                      indexes: Array.from(st.indexNames || [])
                    });
                  }
                } catch (_) {
                  for (const sname of names) {
                    list.push({ name: sname, key_path: null, auto_increment: false, indexes: [] });
                  }
                }
              }
              db.close();
              finish(list);
            } catch (_) { finish([]); }
          };
          req.onerror = () => { clearTimeout(timer); finish([]); };
          req.onblocked = () => { clearTimeout(timer); finish([]); };
        } catch (_) { clearTimeout(timer); finish([]); }
      });
      out.push({
        name: info.name,
        version: Number(info.version || 0),
        security_origin: origin,
        object_stores: stores
      });
    }
    return out;
  } catch (_) {
    return [];
  }
})()"#;
        let val = self.eval_js(js).await.unwrap_or_else(|_| json!([]));
        Ok(serde_json::from_value(val).unwrap_or_default())
    }

    /// Capture live page navigation and resource timings and assemble a valid HAR 1.2 JSON object.
    pub async fn export_har(&self) -> Result<Value> {
        let js = r#"(() => {
  const timeOrigin = (typeof performance !== 'undefined' && typeof performance.timeOrigin === 'number')
    ? performance.timeOrigin
    : Date.now();
  const mapEntry = (e, kind) => ({
    name: e.name || (kind === 'navigation' && typeof location !== 'undefined' ? location.href : ''),
    entryType: kind,
    initiatorType: e.initiatorType || kind,
    startTime: typeof e.startTime === 'number' ? e.startTime : 0,
    duration: typeof e.duration === 'number' ? e.duration : 0,
    nextHopProtocol: e.nextHopProtocol || 'HTTP/1.1',
    domainLookupStart: typeof e.domainLookupStart === 'number' ? e.domainLookupStart : 0,
    domainLookupEnd: typeof e.domainLookupEnd === 'number' ? e.domainLookupEnd : 0,
    connectStart: typeof e.connectStart === 'number' ? e.connectStart : 0,
    connectEnd: typeof e.connectEnd === 'number' ? e.connectEnd : 0,
    secureConnectionStart: typeof e.secureConnectionStart === 'number' ? e.secureConnectionStart : 0,
    requestStart: typeof e.requestStart === 'number' ? e.requestStart : 0,
    responseStart: typeof e.responseStart === 'number' ? e.responseStart : 0,
    responseEnd: typeof e.responseEnd === 'number' ? e.responseEnd : 0,
    transferSize: typeof e.transferSize === 'number' ? e.transferSize : 0,
    encodedBodySize: typeof e.encodedBodySize === 'number' ? e.encodedBodySize : 0,
    decodedBodySize: typeof e.decodedBodySize === 'number' ? e.decodedBodySize : 0,
    responseStatus: typeof e.responseStatus === 'number' ? e.responseStatus : 200,
    contentType: e.contentType || (kind === 'navigation' ? 'text/html' : ''),
    domContentLoadedEventEnd: typeof e.domContentLoadedEventEnd === 'number' ? e.domContentLoadedEventEnd : -1,
    loadEventEnd: typeof e.loadEventEnd === 'number' ? e.loadEventEnd : -1
  });
  const navigations = (typeof performance !== 'undefined' && typeof performance.getEntriesByType === 'function')
    ? performance.getEntriesByType('navigation').map(e => mapEntry(e, 'navigation'))
    : [];
  const resources = (typeof performance !== 'undefined' && typeof performance.getEntriesByType === 'function')
    ? performance.getEntriesByType('resource').map(e => mapEntry(e, 'resource'))
    : [];
  return {
    url: (typeof location !== 'undefined' && location.href) ? location.href : '',
    title: (typeof document !== 'undefined' && document.title) ? document.title : '',
    userAgent: (typeof navigator !== 'undefined' && navigator.userAgent) ? navigator.userAgent : '',
    timeOrigin,
    navigations,
    resources
  };
})()"#;
        let telemetry = self.eval_js(js).await?;
        Ok(build_har_1_2(&telemetry))
    }

    /// Print the active page to PDF via CDP `Page.printToPDF`, returning base64-encoded PDF bytes.
    pub async fn print_pdf(&self, landscape: bool, print_background: bool) -> Result<String> {
        let res = self
            .send(
                "Page.printToPDF",
                json!({
                    "landscape": landscape,
                    "printBackground": print_background
                }),
            )
            .await?;
        res.get("data")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| AvkError::Runtime("Page.printToPDF response missing data".into()))
    }

    /// Poll cleanly every 100ms up to `timeout_ms.clamp(100, 30_000)` until all specified
    /// conditions (`selector`, `text`, `url_contains`) match on the active page.
    pub async fn wait_for(
        &self,
        selector: Option<&str>,
        text: Option<&str>,
        url_contains: Option<&str>,
        timeout_ms: u64,
    ) -> Result<Value> {
        let sel = selector.filter(|s| !s.trim().is_empty());
        let txt = text.filter(|s| !s.is_empty());
        let url_sub = url_contains.filter(|s| !s.trim().is_empty());
        if sel.is_none() && txt.is_none() && url_sub.is_none() {
            return Err(AvkError::InvalidArg(
                "wait_for requires at least one of selector, text, or url_contains".into(),
            ));
        }

        let max_wait_ms = timeout_ms.clamp(100, 30_000);
        let sel_j = serde_json::to_string(&sel)?;
        let txt_j = serde_json::to_string(&txt)?;
        let url_j = serde_json::to_string(&url_sub)?;
        let check_js = format!(
            r#"(() => {{
  const sel = {sel_j};
  const txt = {txt_j};
  const urlSub = {url_j};
  const href = (typeof location !== 'undefined' && location.href) ? location.href : '';
  const title = (typeof document !== 'undefined' && document.title) ? document.title : '';
  if (sel) {{
    let found = null;
    try {{ found = document.querySelector(sel); }} catch (_) {{ found = null; }}
    if (!found) return {{ matched: false, url: href, title }};
  }}
  if (txt) {{
    const bodyText = (document.body && (document.body.innerText || document.body.textContent)) || '';
    if (!bodyText.includes(txt)) return {{ matched: false, url: href, title }};
  }}
  if (urlSub && !href.includes(urlSub)) {{
    return {{ matched: false, url: href, title }};
  }}
  return {{ matched: true, url: href, title }};
}})()"#
        );

        let started = tokio::time::Instant::now();
        let deadline = started + Duration::from_millis(max_wait_ms);
        loop {
            if let Ok(val) = self.eval_js(&check_js).await {
                if val.get("matched").and_then(|v| v.as_bool()).unwrap_or(false) {
                    return Ok(json!({
                        "matched": true,
                        "elapsed_ms": started.elapsed().as_millis() as u64,
                        "url": val.get("url").and_then(|v| v.as_str()).unwrap_or(""),
                        "title": val.get("title").and_then(|v| v.as_str()).unwrap_or("")
                    }));
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(AvkError::Runtime(format!(
                    "wait_for timed out after {max_wait_ms}ms (selector={sel:?}, text={txt:?}, url_contains={url_sub:?})"
                )));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Scroll an element into view (by `data-avk-ref` or CSS selector) or scroll the window by
    /// absolute `(x, y)` or relative `(delta_x, delta_y)`, returning `{ scrollX, scrollY, scrollHeight }`.
    pub async fn scroll_page(
        &self,
        x: Option<f64>,
        y: Option<f64>,
        delta_x: Option<f64>,
        delta_y: Option<f64>,
        selector: Option<&str>,
    ) -> Result<Value> {
        let sel = selector.filter(|s| !s.trim().is_empty());
        let sel_j = serde_json::to_string(&sel)?;
        let x_j = serde_json::to_string(&x)?;
        let y_j = serde_json::to_string(&y)?;
        let dx_j = serde_json::to_string(&delta_x)?;
        let dy_j = serde_json::to_string(&delta_y)?;

        let js = format!(
            r#"(() => {{
  const sel = {sel_j};
  const x = {x_j};
  const y = {y_j};
  const dx = {dx_j};
  const dy = {dy_j};
  if (sel) {{
    let el = null;
    try {{ el = document.querySelector('[data-avk-ref="' + sel.replace(/"/g, '\\"') + '"]'); }} catch (_) {{}}
    if (!el) {{
      try {{ el = document.querySelector(sel); }} catch (_) {{}}
    }}
    if (!el) return {{ found: false }};
    el.scrollIntoView({{ block: 'center', inline: 'center', behavior: 'instant' }});
  }} else if (x !== null || y !== null) {{
    window.scrollTo(x !== null ? x : (window.scrollX || 0), y !== null ? y : (window.scrollY || 0));
  }} else if (dx !== null || dy !== null) {{
    window.scrollBy(dx !== null ? dx : 0, dy !== null ? dy : 0);
  }}
  const docH = document.documentElement ? document.documentElement.scrollHeight : 0;
  const bodyH = document.body ? document.body.scrollHeight : 0;
  return {{
    found: true,
    scrollX: window.scrollX || 0,
    scrollY: window.scrollY || 0,
    scrollHeight: Math.max(docH || 0, bodyH || 0)
  }};
}})()"#
        );

        let val = self.eval_js(&js).await?;
        if val.get("found").and_then(|v| v.as_bool()) == Some(false) {
            return Err(AvkError::NotFound(format!(
                "scroll_page target not found: {}",
                sel.unwrap_or("")
            )));
        }
        Ok(json!({
            "scrollX": val.get("scrollX").and_then(|v| v.as_f64()).unwrap_or(0.0),
            "scrollY": val.get("scrollY").and_then(|v| v.as_f64()).unwrap_or(0.0),
            "scrollHeight": val.get("scrollHeight").and_then(|v| v.as_f64()).unwrap_or(0.0)
        }))
    }

    /// Emulate CSS media type and media features (`prefers-color-scheme`, `prefers-reduced-motion`).
    pub async fn emulate_media(
        &self,
        media: Option<&str>,
        color_scheme: Option<&str>,
        reduced_motion: Option<&str>,
    ) -> Result<()> {
        let mut features: Vec<Value> = Vec::new();
        if let Some(cs) = color_scheme {
            features.push(json!({
                "name": "prefers-color-scheme",
                "value": cs
            }));
        }
        if let Some(rm) = reduced_motion {
            features.push(json!({
                "name": "prefers-reduced-motion",
                "value": rm
            }));
        }
        let mut params = serde_json::Map::new();
        if let Some(m) = media {
            params.insert("media".into(), json!(m));
        }
        if !features.is_empty() {
            params.insert("features".into(), Value::Array(features));
        }
        let _ = self
            .send("Emulation.setEmulatedMedia", Value::Object(params))
            .await?;
        Ok(())
    }

    /// Route browser downloads strictly to the avatar's isolated folder via
    /// `Browser.setDownloadBehavior` with fallback to `Page.setDownloadBehavior`.
    pub async fn set_download_dir(&self, download_path: &str) -> Result<()> {
        let trimmed = download_path.trim();
        if trimmed.is_empty() {
            return Err(AvkError::InvalidArg("download_path must not be empty".into()));
        }
        let browser_res = self
            .send(
                "Browser.setDownloadBehavior",
                json!({
                    "behavior": "allow",
                    "downloadPath": trimmed,
                    "eventsEnabled": true
                }),
            )
            .await;
        if browser_res.is_ok() {
            return Ok(());
        }
        let _ = self
            .send(
                "Page.setDownloadBehavior",
                json!({
                    "behavior": "allow",
                    "downloadPath": trimmed
                }),
            )
            .await?;
        Ok(())
    }
}

/// Build a valid HAR 1.2 JSON object from page navigation & resource performance telemetry.
pub fn build_har_1_2(telemetry: &Value) -> Value {
    use chrono::TimeZone;

    let time_origin_ms = telemetry
        .get("timeOrigin")
        .and_then(|v| v.as_f64())
        .unwrap_or_else(|| Utc::now().timestamp_millis() as f64);
    let iso_from_ms = |ms: f64| -> String {
        let whole_ms = ms.round() as i64;
        Utc.timestamp_millis_opt(whole_ms)
            .single()
            .unwrap_or_else(Utc::now)
            .to_rfc3339()
    };

    let page_url = telemetry
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let page_title = telemetry
        .get("title")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(page_url);
    let user_agent = telemetry
        .get("userAgent")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let nav_list = telemetry
        .get("navigations")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let res_list = telemetry
        .get("resources")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let (on_content_load, on_load) = nav_list
        .first()
        .map(|n| {
            let dcl = n
                .get("domContentLoadedEventEnd")
                .and_then(|v| v.as_f64())
                .filter(|&v| v >= 0.0)
                .unwrap_or(-1.0);
            let load = n
                .get("loadEventEnd")
                .and_then(|v| v.as_f64())
                .filter(|&v| v >= 0.0)
                .unwrap_or(-1.0);
            (dcl, load)
        })
        .unwrap_or((-1.0, -1.0));

    let page_id = "page_1";
    let pages = vec![json!({
        "startedDateTime": iso_from_ms(time_origin_ms),
        "id": page_id,
        "title": page_title,
        "pageTimings": {
            "onContentLoad": on_content_load,
            "onLoad": on_load
        }
    })];

    let mut entries: Vec<Value> = Vec::with_capacity(nav_list.len() + res_list.len());
    for item in nav_list.iter().chain(res_list.iter()) {
        let url = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if url.is_empty() {
            continue;
        }
        let start_time = item.get("startTime").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let duration = item
            .get("duration")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0)
            .max(0.0);
        let http_version = item
            .get("nextHopProtocol")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("HTTP/1.1");
        let initiator = item
            .get("initiatorType")
            .and_then(|v| v.as_str())
            .unwrap_or("other");
        let status = item
            .get("responseStatus")
            .and_then(|v| v.as_u64())
            .unwrap_or(200);
        let transfer_size = item
            .get("transferSize")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let encoded_size = item
            .get("encodedBodySize")
            .and_then(|v| v.as_i64())
            .unwrap_or(-1);
        let decoded_size = item
            .get("decodedBodySize")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let mime_type = item
            .get("contentType")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| match initiator {
                "navigation" => "text/html",
                "script" => "application/javascript",
                "css" | "link" => "text/css",
                "img" => "image/*",
                "fetch" | "xmlhttprequest" => "application/json",
                _ => "application/octet-stream",
            });

        let dns_start = item.get("domainLookupStart").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let dns_end = item.get("domainLookupEnd").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let conn_start = item.get("connectStart").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let conn_end = item.get("connectEnd").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let ssl_start = item.get("secureConnectionStart").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let req_start = item.get("requestStart").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let resp_start = item.get("responseStart").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let resp_end = item.get("responseEnd").and_then(|v| v.as_f64()).unwrap_or(0.0);

        let dns = if dns_end > dns_start { dns_end - dns_start } else { -1.0 };
        let connect = if conn_end > conn_start { conn_end - conn_start } else { -1.0 };
        let ssl = if ssl_start > 0.0 && conn_end > ssl_start {
            conn_end - ssl_start
        } else {
            -1.0
        };
        let wait = if resp_start > req_start && req_start > 0.0 {
            resp_start - req_start
        } else {
            0.0
        };
        let receive = if resp_end > resp_start && resp_start > 0.0 {
            resp_end - resp_start
        } else {
            0.0
        };
        let blocked = if dns_start > start_time {
            dns_start - start_time
        } else {
            0.0
        };

        let query_string: Vec<Value> = url
            .split_once('?')
            .map(|(_, q)| {
                let q_clean = q.split('#').next().unwrap_or(q);
                q_clean
                    .split('&')
                    .filter(|p| !p.is_empty())
                    .map(|pair| {
                        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
                        json!({ "name": k, "value": v })
                    })
                    .collect()
            })
            .unwrap_or_default();

        entries.push(json!({
            "pageref": page_id,
            "startedDateTime": iso_from_ms(time_origin_ms + start_time),
            "time": duration,
            "request": {
                "method": "GET",
                "url": url,
                "httpVersion": http_version,
                "cookies": [],
                "headers": [],
                "queryString": query_string,
                "headersSize": -1,
                "bodySize": -1
            },
            "response": {
                "status": status,
                "statusText": if status == 200 { "OK" } else { "" },
                "httpVersion": http_version,
                "cookies": [],
                "headers": [],
                "content": {
                    "size": decoded_size,
                    "mimeType": mime_type
                },
                "redirectURL": "",
                "headersSize": -1,
                "bodySize": encoded_size,
                "_transferSize": transfer_size
            },
            "cache": {},
            "timings": {
                "blocked": blocked,
                "dns": dns,
                "connect": connect,
                "ssl": ssl,
                "send": 0.0,
                "wait": wait,
                "receive": receive
            },
            "_initiatorType": initiator
        }));
    }

    json!({
        "log": {
            "version": "1.2",
            "creator": {
                "name": "Avalokite",
                "version": "0.0.2"
            },
            "browser": {
                "name": "Chromium",
                "version": user_agent
            },
            "pages": pages,
            "entries": entries
        }
    })
}

/// Evaluate a live probe JS snippet in the active tab and compare every configured
/// field of `expected` against the observed browser runtime values (`PASS` / `DIFF` / `SKIP`).
pub async fn verify_identity(
    session: &CdpSession,
    expected: &IdentityComponent,
) -> Result<IdentityVerificationReport> {
    let allowlist_json = serde_json::to_string(&expected.font_allowlist)?;
    let probe_js = format!(
        r#"(() => {{
  const allow = new Set(({allowlist_json}).map(s => String(s).toLowerCase().trim()));
  let webglVendor = null, webglRenderer = null;
  try {{
    const c = document.createElement('canvas');
    const gl = c.getContext('webgl') || c.getContext('experimental-webgl');
    if (gl) {{
      const dbg = gl.getExtension('WEBGL_debug_renderer_info');
      webglVendor = gl.getParameter(dbg ? dbg.UNMASKED_VENDOR_WEBGL : 37445);
      webglRenderer = gl.getParameter(dbg ? dbg.UNMASKED_RENDERER_WEBGL : 37446);
    }}
  }} catch (_) {{}}
  let fontUnlistedBlocked = null;
  let fontShieldWrapped = false;
  try {{
    if (document.fonts && typeof document.fonts.check === 'function') {{
      fontShieldWrapped = !String(document.fonts.check).includes('[native code]');
      const probeFont = allow.has('__avk_unlisted_probe_font__') ? '__avk_other_unlisted__' : '__avk_unlisted_probe_font__';
      fontUnlistedBlocked = document.fonts.check('12px "' + probeFont + '"') === false;
    }}
  }} catch (_) {{}}
  return {{
    userAgent: navigator.userAgent || null,
    userAgentDataMobile: navigator.userAgentData ? Boolean(navigator.userAgentData.mobile) : null,
    userAgentDataPlatform: (navigator.userAgentData && typeof navigator.userAgentData.platform === 'string') ? navigator.userAgentData.platform : null,
    timezone: (() => {{ try {{ return Intl.DateTimeFormat().resolvedOptions().timeZone || null; }} catch (_) {{ return null; }} }})(),
    language: navigator.language || null,
    languages: Array.isArray(navigator.languages) ? Array.from(navigator.languages) : [],
    platform: navigator.platform || null,
    hardwareConcurrency: typeof navigator.hardwareConcurrency === 'number' ? navigator.hardwareConcurrency : null,
    deviceMemory: typeof navigator.deviceMemory === 'number' ? navigator.deviceMemory : null,
    screenWidth: window.screen ? window.screen.width : null,
    screenHeight: window.screen ? window.screen.height : null,
    colorDepth: window.screen ? window.screen.colorDepth : null,
    webglVendor,
    webglRenderer,
    webdriver: Boolean(navigator.webdriver),
    batteryBlocked: typeof navigator.getBattery === 'undefined',
    fontUnlistedBlocked,
    fontShieldWrapped
  }};
}})()"#
    );

    let probe = session.eval_js(&probe_js).await?;
    Ok(evaluate_identity_probe(expected, &probe))
}

/// Pure comparator turning a raw browser probe JSON object into an `IdentityVerificationReport`.
pub fn evaluate_identity_probe(
    expected: &IdentityComponent,
    probe: &Value,
) -> IdentityVerificationReport {
    let mut items: Vec<IdentityCheckItem> = Vec::new();

    let get_str = |k: &str| -> Option<String> {
        probe
            .get(k)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    };
    let get_bool = |k: &str| -> Option<bool> { probe.get(k).and_then(|v| v.as_bool()) };
    let get_f64 = |k: &str| -> Option<f64> { probe.get(k).and_then(|v| v.as_f64()) };
    let get_u64 = |k: &str| -> Option<u64> { probe.get(k).and_then(|v| v.as_u64()) };

    // 1. User-Agent
    let actual_ua = get_str("userAgent");
    match expected.user_agent.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(exp) => items.push(IdentityCheckItem {
            field: "userAgent".into(),
            expected: Some(exp.to_string()),
            actual: actual_ua.clone(),
            status: if actual_ua.as_deref() == Some(exp) {
                "PASS".into()
            } else {
                "DIFF".into()
            },
            detail: None,
        }),
        None => items.push(IdentityCheckItem {
            field: "userAgent".into(),
            expected: None,
            actual: actual_ua,
            status: "SKIP".into(),
            detail: None,
        }),
    }

    // 2. userAgentData.mobile & userAgentData.platform (derived Client Hints)
    let has_ua_and_ch = expected
        .user_agent
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .is_some()
        && expected.sync_client_hints;
    let derived_ch = if has_ua_and_ch {
        derive_client_hints(expected)
    } else {
        None
    };

    let actual_mobile = get_bool("userAgentDataMobile").map(|b| b.to_string());
    if has_ua_and_ch {
        let exp_mobile = derived_ch
            .as_ref()
            .map(|ch| ch.mobile)
            .unwrap_or(expected.is_mobile);
        let status = match get_bool("userAgentDataMobile") {
            Some(act) if act == exp_mobile => "PASS",
            Some(_) => "DIFF",
            None => "SKIP",
        };
        items.push(IdentityCheckItem {
            field: "userAgentData.mobile".into(),
            expected: Some(exp_mobile.to_string()),
            actual: actual_mobile,
            status: status.into(),
            detail: if status == "SKIP" {
                Some("navigator.userAgentData unavailable in this engine/context".into())
            } else {
                None
            },
        });
    } else {
        items.push(IdentityCheckItem {
            field: "userAgentData.mobile".into(),
            expected: None,
            actual: actual_mobile,
            status: "SKIP".into(),
            detail: None,
        });
    }

    let actual_ch_platform = get_str("userAgentDataPlatform");
    if let Some(ref ch) = derived_ch {
        let status = match actual_ch_platform.as_deref() {
            Some(act) if act == ch.platform => "PASS",
            Some(_) => "DIFF",
            None => "SKIP",
        };
        items.push(IdentityCheckItem {
            field: "userAgentData.platform".into(),
            expected: Some(ch.platform.clone()),
            actual: actual_ch_platform,
            status: status.into(),
            detail: if status == "SKIP" {
                Some("navigator.userAgentData.platform unavailable in this engine/context".into())
            } else {
                None
            },
        });
    } else {
        items.push(IdentityCheckItem {
            field: "userAgentData.platform".into(),
            expected: None,
            actual: actual_ch_platform,
            status: "SKIP".into(),
            detail: None,
        });
    }

    // 3. Timezone
    let actual_tz = get_str("timezone");
    match expected.timezone.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(exp) => items.push(IdentityCheckItem {
            field: "timezone".into(),
            expected: Some(exp.to_string()),
            actual: actual_tz.clone(),
            status: if actual_tz.as_deref() == Some(exp) {
                "PASS".into()
            } else {
                "DIFF".into()
            },
            detail: None,
        }),
        None => items.push(IdentityCheckItem {
            field: "timezone".into(),
            expected: None,
            actual: actual_tz,
            status: "SKIP".into(),
            detail: None,
        }),
    }

    // 4. Language (compare primary accept_language tag or locale)
    let actual_lang = get_str("language");
    let expected_lang = expected
        .accept_language
        .as_deref()
        .and_then(|s| s.split(',').next())
        .and_then(|s| s.split(';').next())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| expected.locale.clone().filter(|s| !s.trim().is_empty()));
    match expected_lang {
        Some(exp) => {
            let matched = actual_lang
                .as_deref()
                .map(|a| a.eq_ignore_ascii_case(&exp))
                .unwrap_or(false);
            items.push(IdentityCheckItem {
                field: "language".into(),
                expected: Some(exp),
                actual: actual_lang,
                status: if matched { "PASS".into() } else { "DIFF".into() },
                detail: None,
            });
        }
        None => items.push(IdentityCheckItem {
            field: "language".into(),
            expected: None,
            actual: actual_lang,
            status: "SKIP".into(),
            detail: None,
        }),
    }

    // 5. Platform
    let actual_plat = get_str("platform");
    match expected.platform.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(exp) => items.push(IdentityCheckItem {
            field: "platform".into(),
            expected: Some(exp.to_string()),
            actual: actual_plat.clone(),
            status: if actual_plat.as_deref() == Some(exp) {
                "PASS".into()
            } else {
                "DIFF".into()
            },
            detail: None,
        }),
        None => items.push(IdentityCheckItem {
            field: "platform".into(),
            expected: None,
            actual: actual_plat,
            status: "SKIP".into(),
            detail: None,
        }),
    }

    // 6. hardwareConcurrency
    let actual_cores = get_u64("hardwareConcurrency");
    match expected.hardware_concurrency {
        Some(exp) => items.push(IdentityCheckItem {
            field: "hardwareConcurrency".into(),
            expected: Some(exp.to_string()),
            actual: actual_cores.map(|v| v.to_string()),
            status: if actual_cores == Some(exp as u64) {
                "PASS".into()
            } else {
                "DIFF".into()
            },
            detail: None,
        }),
        None => items.push(IdentityCheckItem {
            field: "hardwareConcurrency".into(),
            expected: None,
            actual: actual_cores.map(|v| v.to_string()),
            status: "SKIP".into(),
            detail: None,
        }),
    }

    // 7. deviceMemory
    let actual_mem = get_f64("deviceMemory");
    match expected.device_memory_gb {
        Some(exp) => {
            let ok = actual_mem
                .map(|a| (a - exp).abs() < 0.01)
                .unwrap_or(false);
            items.push(IdentityCheckItem {
                field: "deviceMemory".into(),
                expected: Some(format!("{exp}")),
                actual: actual_mem.map(|v| format!("{v}")),
                status: if ok { "PASS".into() } else { "DIFF".into() },
                detail: None,
            });
        }
        None => items.push(IdentityCheckItem {
            field: "deviceMemory".into(),
            expected: None,
            actual: actual_mem.map(|v| format!("{v}")),
            status: "SKIP".into(),
            detail: None,
        }),
    }

    // 8. screen.width & screen.height
    let actual_sw = get_u64("screenWidth");
    let actual_sh = get_u64("screenHeight");
    let actual_screen = match (actual_sw, actual_sh) {
        (Some(w), Some(h)) => Some(format!("{w}x{h}")),
        _ => None,
    };
    if expected.screen_width.is_some() || expected.screen_height.is_some() {
        let exp_str = format!(
            "{}x{}",
            expected
                .screen_width
                .map(|v| v.to_string())
                .unwrap_or_else(|| "*".into()),
            expected
                .screen_height
                .map(|v| v.to_string())
                .unwrap_or_else(|| "*".into())
        );
        let w_ok = expected
            .screen_width
            .map(|e| actual_sw == Some(e as u64))
            .unwrap_or(true);
        let h_ok = expected
            .screen_height
            .map(|e| actual_sh == Some(e as u64))
            .unwrap_or(true);
        items.push(IdentityCheckItem {
            field: "screen".into(),
            expected: Some(exp_str),
            actual: actual_screen,
            status: if w_ok && h_ok {
                "PASS".into()
            } else {
                "DIFF".into()
            },
            detail: None,
        });
    } else {
        items.push(IdentityCheckItem {
            field: "screen".into(),
            expected: None,
            actual: actual_screen,
            status: "SKIP".into(),
            detail: None,
        });
    }

    // 8b. screen.colorDepth
    let actual_cd = get_u64("colorDepth");
    match expected.color_depth {
        Some(exp) => items.push(IdentityCheckItem {
            field: "colorDepth".into(),
            expected: Some(exp.to_string()),
            actual: actual_cd.map(|v| v.to_string()),
            status: if actual_cd == Some(exp as u64) {
                "PASS".into()
            } else {
                "DIFF".into()
            },
            detail: None,
        }),
        None => items.push(IdentityCheckItem {
            field: "colorDepth".into(),
            expected: None,
            actual: actual_cd.map(|v| v.to_string()),
            status: "SKIP".into(),
            detail: None,
        }),
    }

    // 9. webglVendor / webglRenderer
    let actual_wv = get_str("webglVendor");
    match expected.webgl_vendor.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(exp) => items.push(IdentityCheckItem {
            field: "webglVendor".into(),
            expected: Some(exp.to_string()),
            actual: actual_wv.clone(),
            status: if actual_wv.as_deref() == Some(exp) {
                "PASS".into()
            } else {
                "DIFF".into()
            },
            detail: None,
        }),
        None => items.push(IdentityCheckItem {
            field: "webglVendor".into(),
            expected: None,
            actual: actual_wv,
            status: "SKIP".into(),
            detail: None,
        }),
    }

    let actual_wr = get_str("webglRenderer");
    match expected
        .webgl_renderer
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        Some(exp) => items.push(IdentityCheckItem {
            field: "webglRenderer".into(),
            expected: Some(exp.to_string()),
            actual: actual_wr.clone(),
            status: if actual_wr.as_deref() == Some(exp) {
                "PASS".into()
            } else {
                "DIFF".into()
            },
            detail: None,
        }),
        None => items.push(IdentityCheckItem {
            field: "webglRenderer".into(),
            expected: None,
            actual: actual_wr,
            status: "SKIP".into(),
            detail: None,
        }),
    }

    // 10. webdriver
    let actual_wd = get_bool("webdriver");
    if expected.hide_webdriver {
        items.push(IdentityCheckItem {
            field: "webdriver".into(),
            expected: Some("false".into()),
            actual: actual_wd.map(|b| b.to_string()),
            status: if actual_wd == Some(false) {
                "PASS".into()
            } else {
                "DIFF".into()
            },
            detail: None,
        });
    } else {
        items.push(IdentityCheckItem {
            field: "webdriver".into(),
            expected: None,
            actual: actual_wd.map(|b| b.to_string()),
            status: "SKIP".into(),
            detail: None,
        });
    }

    // 11. fontAllowlist probe
    let font_wrapped = get_bool("fontShieldWrapped").unwrap_or(false);
    let font_unlisted_blocked = get_bool("fontUnlistedBlocked");
    if !expected.font_allowlist.is_empty() {
        let passed = font_wrapped && font_unlisted_blocked == Some(true);
        items.push(IdentityCheckItem {
            field: "fontAllowlist".into(),
            expected: Some(format!("shield active ({} fonts)", expected.font_allowlist.len())),
            actual: Some(format!(
                "wrapped={font_wrapped}, unlisted_blocked={}",
                font_unlisted_blocked
                    .map(|b| b.to_string())
                    .unwrap_or_else(|| "unknown".into())
            )),
            status: if passed { "PASS".into() } else { "DIFF".into() },
            detail: None,
        });
    } else {
        items.push(IdentityCheckItem {
            field: "fontAllowlist".into(),
            expected: None,
            actual: Some(format!("wrapped={font_wrapped}")),
            status: "SKIP".into(),
            detail: None,
        });
    }

    // 12. battery API block
    let battery_blocked = get_bool("batteryBlocked");
    if expected.block_battery_api {
        items.push(IdentityCheckItem {
            field: "blockBatteryApi".into(),
            expected: Some("blocked".into()),
            actual: battery_blocked.map(|b| if b { "blocked" } else { "exposed" }.into()),
            status: if battery_blocked == Some(true) {
                "PASS".into()
            } else {
                "DIFF".into()
            },
            detail: None,
        });
    } else {
        items.push(IdentityCheckItem {
            field: "blockBatteryApi".into(),
            expected: None,
            actual: battery_blocked.map(|b| if b { "blocked" } else { "exposed" }.into()),
            status: "SKIP".into(),
            detail: None,
        });
    }

    let passed = items.iter().filter(|i| i.status == "PASS").count();
    let diff = items.iter().filter(|i| i.status == "DIFF").count();
    let skipped = items.iter().filter(|i| i.status == "SKIP").count();

    IdentityVerificationReport {
        checked_at: Some(Utc::now()),
        all_passed: diff == 0,
        passed,
        diff,
        skipped,
        items,
        raw_probe: probe.clone(),
    }
}

/// Capture an AI-Agent structured DOM snapshot of the active page.
///
/// Assigns stable `data-avk-ref="e1"`, `"e2"`, ... handles to visible interactive elements
/// (`a`, `button`, `input`, `textarea`, `select`, `[role=button]`, `[onclick]`, `[contenteditable]`)
/// and returns page URL, title, compact text excerpt (max 4000 chars), and bounded interactive nodes.
pub async fn capture_dom_snapshot(
    session: &CdpSession,
    max_nodes: usize,
) -> Result<DomPageSnapshot> {
    let limit = max_nodes.clamp(1, 500);
    let js = format!(
        r#"(() => {{
  const MAX_NODES = {limit};
  const selector = 'a[href], button, input, textarea, select, [role="button"], [role="link"], [role="textbox"], [role="checkbox"], [role="tab"], [onclick], [contenteditable="true"], [contenteditable=""]';
  const els = Array.from(document.querySelectorAll(selector));
  const nodes = [];
  let totalVisible = 0;
  for (const el of els) {{
    try {{
      const style = window.getComputedStyle(el);
      if (style.display === 'none' || style.visibility === 'hidden' || parseFloat(style.opacity || '1') <= 0) continue;
      const rect = el.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) continue;
      totalVisible++;
      if (nodes.length >= MAX_NODES) continue;
      const refId = 'e' + totalVisible;
      el.setAttribute('data-avk-ref', refId);
      const rawText = (el.innerText || el.value || el.getAttribute('aria-label') || el.getAttribute('title') || '').replace(/\s+/g, ' ').trim();
      nodes.push({{
        ref_id: refId,
        tag: (el.tagName || '').toLowerCase(),
        role: el.getAttribute('role') || '',
        text: rawText.slice(0, 160),
        placeholder: el.getAttribute('placeholder') || '',
        href: el.getAttribute('href') || '',
        cx: Math.round((rect.left + rect.width / 2) * 10) / 10,
        cy: Math.round((rect.top + rect.height / 2) * 10) / 10,
        width: Math.round(rect.width * 10) / 10,
        height: Math.round(rect.height * 10) / 10
      }});
    }} catch (_) {{}}
  }}
  const bodyText = document.body && document.body.innerText
    ? document.body.innerText.replace(/\s+/g, ' ').trim().slice(0, 4000)
    : '';
  return {{
    url: location.href || '',
    title: document.title || '',
    text_excerpt: bodyText,
    total_interactive: totalVisible,
    nodes
  }};
}})()"#
    );

    let val = session.eval_js(&js).await?;
    Ok(serde_json::from_value(val)?)
}

/// Locate a page element by `data-avk-ref` (e.g. `"e1"`) or fallback CSS selector,
/// scroll it into view, read its live viewport `(cx, cy)`, and dispatch a non-stealing
/// CDP Input event (`click` | `double_click` | `right_click` | `type` | `fill` | `focus` |
/// `hover` | `press` | `select_option` | `check` | `uncheck` | `upload_file` | `back` |
/// `forward` | `reload`).
///
/// Backwards-compatible wrapper delegating to [`CdpSession::agent_act_ex`] with default fast options.
pub async fn agent_act_by_ref(
    session: &CdpSession,
    ref_id_or_selector: &str,
    action: &str,
    text: Option<&str>,
) -> Result<Value> {
    session
        .agent_act_ex(ref_id_or_selector, action, text, &AgentActOptions::default())
        .await
}

/// Capture full semantic state (tabs, scroll positions, all cookies, per-origin storage) over CDP.
pub async fn capture_semantic_state(port: u16) -> Result<SemanticState> {
    let tabs_info = list_page_tabs(port).await?;
    let mut captured_tabs = Vec::new();
    let mut storage_list = Vec::new();
    let mut cookies = Vec::new();
    let mut got_cookies = false;

    for tab in tabs_info {
        let ws = match tab.ws_url {
            Some(ref u) => u.clone(),
            None => continue,
        };
        if let Ok(sess) = CdpSession::connect(&ws).await {
            if !got_cookies {
                if let Ok(c) = sess.get_all_cookies().await {
                    cookies = c;
                    got_cookies = true;
                }
            }
            let scroll = sess
                .eval_js("({x: window.scrollX || 0, y: window.scrollY || 0})")
                .await
                .unwrap_or(json!({"x":0,"y":0}));
            captured_tabs.push(CapturedTab {
                url: tab.url.clone(),
                title: tab.title.clone(),
                scroll_x: scroll.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0),
                scroll_y: scroll.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0),
            });
            if tab.url.starts_with("http://") || tab.url.starts_with("https://") {
                if let Ok(st) = sess.get_storage().await {
                    if !st.origin.is_empty()
                        && (!st.local_storage.is_empty() || !st.session_storage.is_empty())
                    {
                        storage_list.push(st);
                    }
                }
            }
        }
    }

    Ok(SemanticState {
        captured_at: Some(Utc::now()),
        tabs: captured_tabs,
        cookies,
        storage: storage_list,
    })
}

/// Restore semantic state (cookies, tabs, storage, scroll positions) into a running Chromium CDP port.
pub async fn restore_semantic_state(port: u16, state: &SemanticState) -> Result<Value> {
    let first = CdpSession::connect_first_page(port).await?;
    let cookies_restored = first.set_cookies(state.cookies.clone()).await?;
    let mut tabs_opened = 0usize;
    let mut storage_restored = 0usize;

    for (idx, tab) in state.tabs.iter().enumerate() {
        if tab.url.is_empty() || tab.url == "about:blank" {
            continue;
        }
        let target_session = if idx == 0 {
            let _ = first.navigate(&tab.url).await;
            None
        } else {
            match open_tab(port, &tab.url).await {
                Ok(t) => match t.ws_url {
                    Some(ws) => CdpSession::connect(&ws).await.ok(),
                    None => None,
                },
                Err(_) => None,
            }
        };
        tabs_opened += 1;
        tokio::time::sleep(Duration::from_millis(250)).await;

        let sess = target_session.as_ref().unwrap_or(&first);
        if tab.scroll_x != 0.0 || tab.scroll_y != 0.0 {
            let _ = sess
                .eval_js(&format!(
                    "window.scrollTo({}, {})",
                    tab.scroll_x, tab.scroll_y
                ))
                .await;
        }
        // Apply matching origin storage if present
        for st in &state.storage {
            if !st.origin.is_empty() && tab.url.starts_with(&st.origin) {
                for (k, v) in &st.local_storage {
                    let _ = sess.set_storage_item("local", k, v).await;
                }
                for (k, v) in &st.session_storage {
                    let _ = sess.set_storage_item("session", k, v).await;
                }
                storage_restored += 1;
            }
        }
    }

    Ok(json!({
        "cookies_restored": cookies_restored,
        "tabs_opened": tabs_opened,
        "storage_origins_restored": storage_restored
    }))
}

/// Case-insensitive CDP `resourceType` matcher supporting common aliases
/// (`image`/`img`, `stylesheet`/`css`, `font`, `media`, `other`, `websocket`/`ws`,
/// `ping`/`beacon`, `script`/`js`).
pub fn matches_blocked_resource_type(resource_type: &str, blocked: &[String]) -> bool {
    let canonical = |s: &str| -> String {
        match s.trim().to_ascii_lowercase().as_str() {
            "img" | "images" => "image".into(),
            "css" | "styles" | "stylesheets" => "stylesheet".into(),
            "fonts" => "font".into(),
            "videos" | "audio" => "media".into(),
            "beacon" => "ping".into(),
            "ws" | "websockets" => "websocket".into(),
            "js" | "scripts" => "script".into(),
            other => other.to_string(),
        }
    };

    let rt = canonical(resource_type);
    if rt.is_empty() {
        return false;
    }
    blocked.iter().any(|entry| {
        let b = canonical(entry);
        !b.is_empty() && b == rt
    })
}

/// Spawn a live CDP `Fetch` interceptor task on a tab to replace responses/cache/headers in real time.
///
/// Backward-compatible wrapper around [`spawn_cdp_fetch_interceptor_live`] for static rule sets.
pub async fn spawn_cdp_fetch_interceptor(
    ws_url: String,
    rules: Vec<RewriteRule>,
) -> Result<tokio::task::JoinHandle<()>> {
    spawn_cdp_fetch_interceptor_live(ws_url, Arc::new(RwLock::new(rules))).await
}

/// Spawn a live-reloadable HTTP + HTTPS CDP `Fetch` interceptor task on a tab.
///
/// Backwards-compatible wrapper around [`spawn_cdp_fetch_interceptor_live_v2`] with an empty
/// resource-type blocklist.
pub async fn spawn_cdp_fetch_interceptor_live(
    ws_url: String,
    rules: Arc<RwLock<Vec<RewriteRule>>>,
) -> Result<tokio::task::JoinHandle<()>> {
    spawn_cdp_fetch_interceptor_live_v2(ws_url, rules, Arc::new(RwLock::new(Vec::new()))).await
}

/// Spawn a live-reloadable HTTP + HTTPS CDP `Fetch` interceptor task with live resource-type
/// blocking (`image`, `stylesheet`, `font`, `media`, `other`, `websocket`, `ping`/`beacon`, etc.).
///
/// Always enables both `Request` and `Response` stages with `urlPattern: "*"` (covering
/// both `http://*` and `https://*` natively inside Chromium's network stack without MITM certs)
/// and reads the latest `rules` and `blocked_resource_types` on every paused event so live edits
/// take effect immediately without restarting the browser.
pub async fn spawn_cdp_fetch_interceptor_live_v2(
    ws_url: String,
    rules: Arc<RwLock<Vec<RewriteRule>>>,
    blocked_resource_types: Arc<RwLock<Vec<String>>>,
) -> Result<tokio::task::JoinHandle<()>> {
    let sess = Arc::new(CdpSession::connect(&ws_url).await?);
    let mut rx = sess.subscribe();

    let patterns = vec![
        json!({ "urlPattern": "*", "requestStage": "Request" }),
        json!({ "urlPattern": "*", "requestStage": "Response" }),
    ];

    let _ = sess
        .send("Fetch.enable", json!({ "patterns": patterns }))
        .await?;

    let handle = tokio::spawn(async move {
        loop {
            let ev = match rx.recv().await {
                Ok(ev) => ev,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            };
            if ev.method != "Fetch.requestPaused" {
                continue;
            }
            let req_id = match ev.params.get("requestId").and_then(|v| v.as_str()) {
                Some(s) => s.to_string(),
                None => continue,
            };
            let url = ev
                .params
                .pointer("/request/url")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let resource_type = ev
                .params
                .get("resourceType")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let is_response_stage = ev.params.get("responseStatusCode").is_some()
                || ev.params.get("responseErrorReason").is_some();

            if !is_response_stage {
                // ─── Request stage: Resource-Type Blocking (HTTP & HTTPS) ──
                let is_blocked = if resource_type.is_empty() {
                    false
                } else {
                    let guard = blocked_resource_types.read().await;
                    matches_blocked_resource_type(resource_type, &guard)
                };
                if is_blocked {
                    let _ = sess
                        .send(
                            "Fetch.failRequest",
                            json!({
                                "requestId": req_id,
                                "errorReason": "BlockedByClient"
                            }),
                        )
                        .await;
                    continue;
                }
            }

            // Read latest rules snapshot and immediately release the lock before any CDP await.
            let matched = {
                let guard = rules.read().await;
                guard
                    .iter()
                    .find(|r| r.enabled && wildcard_match(&r.url_pattern, url))
                    .cloned()
            };

            if !is_response_stage {
                // ─── Request stage ─────────────────────────────────────────
                if let Some(ref rule) = matched {
                    if let Some(ref body) = rule.replace_body {
                        let mut headers = vec![json!({
                            "name": "Content-Type",
                            "value": rule.replace_content_type.as_deref().unwrap_or("text/html; charset=utf-8")
                        })];
                        if rule.disable_cache {
                            headers.push(json!({
                                "name": "Cache-Control",
                                "value": "no-store, no-cache, must-revalidate"
                            }));
                        }
                        for (k, v) in &rule.set_response_headers {
                            headers.retain(|h| {
                                !h.get("name")
                                    .and_then(|n| n.as_str())
                                    .map(|n| n.eq_ignore_ascii_case(k))
                                    .unwrap_or(false)
                            });
                            headers.push(json!({ "name": k, "value": v }));
                        }
                        let b64 = base64::engine::general_purpose::STANDARD.encode(body.as_bytes());
                        let _ = sess
                            .send(
                                "Fetch.fulfillRequest",
                                json!({
                                    "requestId": req_id,
                                    "responseCode": rule.replace_status.unwrap_or(200),
                                    "responseHeaders": headers,
                                    "body": b64,
                                }),
                            )
                            .await;
                        continue;
                    }

                    let mutates_req = !rule.set_request_headers.is_empty()
                        || !rule.remove_request_headers.is_empty()
                        || rule.disable_cache
                        || rule
                            .body_find
                            .as_deref()
                            .map(|s| !s.is_empty())
                            .unwrap_or(false);
                    if mutates_req {
                        let req_headers = rewrite_cdp_request_headers(
                            ev.params.pointer("/request/headers"),
                            rule,
                        );
                        let _ = sess
                            .send(
                                "Fetch.continueRequest",
                                json!({
                                    "requestId": req_id,
                                    "headers": req_headers,
                                }),
                            )
                            .await;
                        continue;
                    }
                }
                let _ = sess
                    .send("Fetch.continueRequest", json!({ "requestId": req_id }))
                    .await;
            } else {
                // ─── Response stage ────────────────────────────────────────
                let has_network_error_only = ev.params.get("responseErrorReason").is_some()
                    && ev.params.get("responseStatusCode").is_none();
                if !has_network_error_only {
                    if let Some(ref rule) = matched {
                        let status_code = ev
                            .params
                            .get("responseStatusCode")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(200);
                        let has_body_find = rule
                            .body_find
                            .as_deref()
                            .map(|s| !s.is_empty())
                            .unwrap_or(false);
                        let has_resp_header_mods =
                            rule.disable_cache || !rule.set_response_headers.is_empty();

                        if rule.replace_body.is_none() && (has_body_find || has_resp_header_mods) {
                            if let Ok(body_res) = sess
                                .send("Fetch.getResponseBody", json!({ "requestId": req_id }))
                                .await
                            {
                                let raw_body = body_res
                                    .get("body")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                let is_b64 = body_res
                                    .get("base64Encoded")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or(false);
                                let decoded_bytes = if is_b64 {
                                    base64::engine::general_purpose::STANDARD
                                        .decode(raw_body)
                                        .unwrap_or_else(|_| raw_body.as_bytes().to_vec())
                                } else {
                                    raw_body.as_bytes().to_vec()
                                };
                                let final_bytes = if has_body_find {
                                    let needle = rule.body_find.as_deref().unwrap_or("");
                                    let replacement = rule.body_replace.as_deref().unwrap_or("");
                                    match String::from_utf8(decoded_bytes) {
                                        Ok(text) => text.replace(needle, replacement).into_bytes(),
                                        Err(e) => e.into_bytes(),
                                    }
                                } else {
                                    decoded_bytes
                                };
                                let mut headers = rewrite_cdp_response_headers(
                                    ev.params.get("responseHeaders"),
                                    rule,
                                    Some(final_bytes.len()),
                                );
                                headers.retain(|h| {
                                    !h.get("name")
                                        .and_then(|n| n.as_str())
                                        .map(|n| n.eq_ignore_ascii_case("Content-Encoding"))
                                        .unwrap_or(false)
                                });
                                let b64 =
                                    base64::engine::general_purpose::STANDARD.encode(&final_bytes);
                                let _ = sess
                                    .send(
                                        "Fetch.fulfillRequest",
                                        json!({
                                            "requestId": req_id,
                                            "responseCode": rule.replace_status.map(|s| s as u64).unwrap_or(status_code),
                                            "responseHeaders": headers,
                                            "body": b64,
                                        }),
                                    )
                                    .await;
                                continue;
                            } else if has_resp_header_mods {
                                let headers = rewrite_cdp_response_headers(
                                    ev.params.get("responseHeaders"),
                                    rule,
                                    None,
                                );
                                let _ = sess
                                    .send(
                                        "Fetch.continueResponse",
                                        json!({
                                            "requestId": req_id,
                                            "responseCode": status_code,
                                            "responseHeaders": headers,
                                        }),
                                    )
                                    .await;
                                continue;
                            }
                        }
                    }
                }
                let _ = sess
                    .send("Fetch.continueResponse", json!({ "requestId": req_id }))
                    .await;
            }
        }
    });
    Ok(handle)
}

fn rewrite_cdp_request_headers(raw_headers: Option<&Value>, rule: &RewriteRule) -> Vec<Value> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    if let Some(obj) = raw_headers.and_then(|v| v.as_object()) {
        for (k, v) in obj {
            if let Some(vs) = v.as_str() {
                pairs.push((k.clone(), vs.to_string()));
            }
        }
    }

    for rem in &rule.remove_request_headers {
        pairs.retain(|(k, _)| !k.eq_ignore_ascii_case(rem));
    }
    if rule.disable_cache {
        pairs.retain(|(k, _)| {
            !k.eq_ignore_ascii_case("If-None-Match") && !k.eq_ignore_ascii_case("If-Modified-Since")
        });
    }
    if rule.body_find.as_deref().map(|s| !s.is_empty()).unwrap_or(false) {
        pairs.retain(|(k, _)| !k.eq_ignore_ascii_case("Accept-Encoding"));
    }
    for (k, v) in &rule.set_request_headers {
        pairs.retain(|(ek, _)| !ek.eq_ignore_ascii_case(k));
        pairs.push((k.clone(), v.clone()));
    }

    pairs
        .into_iter()
        .map(|(name, value)| json!({ "name": name, "value": value }))
        .collect()
}

fn rewrite_cdp_response_headers(
    raw_headers: Option<&Value>,
    rule: &RewriteRule,
    new_content_length: Option<usize>,
) -> Vec<Value> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    if let Some(arr) = raw_headers.and_then(|v| v.as_array()) {
        for item in arr {
            if let (Some(n), Some(v)) = (
                item.get("name").and_then(|x| x.as_str()),
                item.get("value").and_then(|x| x.as_str()),
            ) {
                pairs.push((n.to_string(), v.to_string()));
            }
        }
    }

    if rule.disable_cache {
        pairs.retain(|(k, _)| {
            !k.eq_ignore_ascii_case("ETag")
                && !k.eq_ignore_ascii_case("Cache-Control")
                && !k.eq_ignore_ascii_case("Pragma")
                && !k.eq_ignore_ascii_case("Expires")
        });
        pairs.push((
            "Cache-Control".into(),
            "no-store, no-cache, must-revalidate".into(),
        ));
    }

    for (k, v) in &rule.set_response_headers {
        pairs.retain(|(ek, _)| !ek.eq_ignore_ascii_case(k));
        pairs.push((k.clone(), v.clone()));
    }

    if let Some(len) = new_content_length {
        pairs.retain(|(k, _)| !k.eq_ignore_ascii_case("Content-Length"));
        pairs.push(("Content-Length".into(), len.to_string()));
    }

    pairs
        .into_iter()
        .map(|(name, value)| json!({ "name": name, "value": value }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluate_identity_probe_classifies_pass_diff_skip() {
        let mut expected = IdentityComponent::default();
        expected.user_agent = Some("Mozilla/5.0 Chrome/131.0.0.0 Mobile".into());
        expected.is_mobile = true;
        expected.timezone = Some("Asia/Shanghai".into());
        expected.platform = Some("Linux armv8l".into());
        expected.hardware_concurrency = Some(8);
        expected.screen_width = Some(390);
        expected.screen_height = Some(844);
        expected.hide_webdriver = true;
        expected.block_battery_api = true;
        expected.font_allowlist = vec!["Arial".into()];

        let probe = json!({
            "userAgent": "Mozilla/5.0 Chrome/131.0.0.0 Mobile",
            "userAgentDataMobile": true,
            "timezone": "Asia/Shanghai",
            "language": "zh-CN",
            "platform": "Win32",
            "hardwareConcurrency": 8,
            "deviceMemory": 8,
            "screenWidth": 390,
            "screenHeight": 844,
            "webglVendor": "Google",
            "webglRenderer": "ANGLE",
            "webdriver": false,
            "batteryBlocked": true,
            "fontUnlistedBlocked": true,
            "fontShieldWrapped": true
        });

        let report = evaluate_identity_probe(&expected, &probe);
        assert!(!report.all_passed);
        assert_eq!(report.diff, 1); // platform Win32 != Linux armv8l
        assert!(report.passed >= 7);
        assert!(report.skipped >= 1);
        let plat_item = report.items.iter().find(|i| i.field == "platform").unwrap();
        assert_eq!(plat_item.status, "DIFF");
        let font_item = report.items.iter().find(|i| i.field == "fontAllowlist").unwrap();
        assert_eq!(font_item.status, "PASS");
    }

    #[test]
    fn cdp_fetch_header_rewriters_apply_remove_disable_cache_and_length() {
        let mut rule = RewriteRule::default();
        rule.remove_request_headers = vec!["X-Tracking".into()];
        rule.set_request_headers
            .insert("User-Agent".into(), "TestAgent/7.5".into());
        rule.disable_cache = true;
        rule.body_find = Some("old".into());
        rule.body_replace = Some("newer".into());

        let req_in = json!({
            "User-Agent": "Orig",
            "X-Tracking": "secret",
            "If-None-Match": "\"abc\"",
            "Accept-Encoding": "gzip, br"
        });
        let req_out = rewrite_cdp_request_headers(Some(&req_in), &rule);
        assert!(req_out.iter().any(|h| h["name"] == "User-Agent" && h["value"] == "TestAgent/7.5"));
        assert!(!req_out.iter().any(|h| h["name"] == "X-Tracking"));
        assert!(!req_out.iter().any(|h| h["name"] == "If-None-Match"));
        assert!(!req_out.iter().any(|h| h["name"] == "Accept-Encoding"));

        let resp_in = json!([
            { "name": "ETag", "value": "\"v1\"" },
            { "name": "Content-Length", "value": "3" }
        ]);
        let resp_out = rewrite_cdp_response_headers(Some(&resp_in), &rule, Some(5));
        assert!(!resp_out.iter().any(|h| h["name"] == "ETag"));
        assert!(resp_out.iter().any(|h| h["name"] == "Cache-Control" && h["value"].as_str().unwrap().contains("no-store")));
        assert!(resp_out.iter().any(|h| h["name"] == "Content-Length" && h["value"] == "5"));
    }

    #[test]
    fn build_har_1_2_constructs_valid_spec_document() {
        let telemetry = json!({
            "url": "https://example.test/app?lang=zh&tab=1",
            "title": "Avalokite Demo",
            "userAgent": "Mozilla/5.0 Chrome/131.0.0.0",
            "timeOrigin": 1700000000000.0,
            "navigations": [{
                "name": "https://example.test/app?lang=zh&tab=1",
                "initiatorType": "navigation",
                "startTime": 0.0,
                "duration": 120.5,
                "nextHopProtocol": "h2",
                "domainLookupStart": 2.0,
                "domainLookupEnd": 12.0,
                "connectStart": 12.0,
                "connectEnd": 35.0,
                "secureConnectionStart": 20.0,
                "requestStart": 36.0,
                "responseStart": 90.0,
                "responseEnd": 115.0,
                "transferSize": 2048,
                "encodedBodySize": 1800,
                "decodedBodySize": 4096,
                "responseStatus": 200,
                "contentType": "text/html; charset=utf-8",
                "domContentLoadedEventEnd": 100.0,
                "loadEventEnd": 120.5
            }],
            "resources": [{
                "name": "https://example.test/static/app.js?v=2",
                "initiatorType": "script",
                "startTime": 50.0,
                "duration": 30.0,
                "nextHopProtocol": "h2",
                "requestStart": 52.0,
                "responseStart": 70.0,
                "responseEnd": 80.0,
                "transferSize": 512,
                "encodedBodySize": 400,
                "decodedBodySize": 1024,
                "responseStatus": 200,
                "contentType": ""
            }]
        });

        let har = build_har_1_2(&telemetry);
        assert_eq!(har["log"]["version"], "1.2");
        assert_eq!(har["log"]["creator"]["name"], "Avalokite");
        assert_eq!(har["log"]["creator"]["version"], "0.0.2");
        assert_eq!(har["log"]["pages"].as_array().unwrap().len(), 1);
        assert_eq!(har["log"]["pages"][0]["title"], "Avalokite Demo");
        let entries = har["log"]["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["request"]["queryString"].as_array().unwrap().len(), 2);
        assert_eq!(entries[0]["timings"]["dns"], 10.0);
        assert_eq!(entries[0]["timings"]["ssl"], 15.0);
        assert_eq!(entries[1]["response"]["content"]["mimeType"], "application/javascript");
    }

    #[tokio::test]
    async fn cdp_session_deep_controls_roundtrip_over_mock_ws() {
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let wait_polls = Arc::new(AtomicU64::new(0));
        let wait_polls_srv = wait_polls.clone();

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
                    "CacheStorage.requestCacheNames" => {
                        let origin = params["securityOrigin"].as_str().unwrap_or("");
                        if origin == "https://cdp.test" {
                            json!({
                                "id": id,
                                "result": {
                                    "caches": [{
                                        "cacheId": "https://cdp.test|v1",
                                        "securityOrigin": "https://cdp.test",
                                        "cacheName": "v1"
                                    }]
                                }
                            })
                        } else {
                            json!({ "id": id, "result": { "caches": [] } })
                        }
                    }
                    "CacheStorage.requestEntries" => json!({
                        "id": id,
                        "result": {
                            "returnCount": 1,
                            "cacheDataEntries": [{
                                "requestURL": "https://cdp.test/data.json",
                                "requestMethod": "GET",
                                "responseStatus": 200,
                                "responseStatusText": "OK",
                                "responseType": "basic",
                                "responseTime": 1700000100.0,
                                "responseHeaders": [{ "name": "Content-Type", "value": "application/json" }]
                            }]
                        }
                    }),
                    "IndexedDB.enable" => json!({ "id": id, "result": {} }),
                    "IndexedDB.requestDatabaseNames" => {
                        let origin = params["securityOrigin"].as_str().unwrap_or("");
                        if origin == "https://cdp.test" {
                            json!({ "id": id, "result": { "databaseNames": ["app_db"] } })
                        } else {
                            json!({ "id": id, "result": { "databaseNames": [] } })
                        }
                    }
                    "IndexedDB.requestDatabase" => json!({
                        "id": id,
                        "result": {
                            "databaseWithObjectStores": {
                                "name": "app_db",
                                "version": 3,
                                "objectStores": [{
                                    "name": "sessions",
                                    "keyPath": { "type": "string", "string": "id" },
                                    "autoIncrement": true,
                                    "indexes": [{ "name": "by_user" }]
                                }]
                            }
                        }
                    }),
                    "Page.printToPDF" => json!({
                        "id": id,
                        "result": { "data": "JVBERi0xLjQK" }
                    }),
                    "Emulation.setEmulatedMedia" => {
                        assert_eq!(params["media"], "print");
                        let feats = params["features"].as_array().unwrap();
                        assert_eq!(feats.len(), 2);
                        json!({ "id": id, "result": {} })
                    }
                    "Browser.setDownloadBehavior" => json!({
                        "id": id,
                        "error": { "code": -32601, "message": "not allowed on page target" }
                    }),
                    "Page.setDownloadBehavior" => {
                        assert_eq!(params["behavior"], "allow");
                        assert_eq!(params["downloadPath"], r"C:\AvkDownloads");
                        json!({ "id": id, "result": {} })
                    }
                    "Runtime.evaluate" => {
                        let expr = params["expression"].as_str().unwrap_or("");
                        let value = if expr.contains("caches.keys") {
                            json!([{
                                "cache_id": "https://fallback.test|fb",
                                "cache_name": "fb",
                                "security_origin": "https://fallback.test",
                                "entry_count": 1,
                                "entries": [{
                                    "url": "https://fallback.test/index.html",
                                    "method": "GET",
                                    "status": 200,
                                    "status_text": "OK",
                                    "response_type": "basic",
                                    "content_type": "text/html",
                                    "response_time": null
                                }]
                            }])
                        } else if expr.contains("cache.put(") {
                            json!({
                                "ok": true,
                                "verified": true,
                                "cache_name": "v1",
                                "url": "https://cdp.test/replaced.json",
                                "status": 200,
                                "content_type": "application/json",
                                "body_bytes": 11,
                                "origin": "https://cdp.test"
                            })
                        } else if expr.contains("cache.delete(") {
                            json!(true)
                        } else if expr.contains("indexedDB.databases") {
                            json!([{
                                "name": "fallback_db",
                                "version": 2,
                                "security_origin": "https://fallback.test",
                                "object_stores": []
                            }])
                        } else if expr.contains("getEntriesByType") {
                            json!({
                                "url": "https://cdp.test/",
                                "title": "Mock Page",
                                "userAgent": "MockChrome",
                                "timeOrigin": 1700000000000.0,
                                "navigations": [{
                                    "name": "https://cdp.test/",
                                    "initiatorType": "navigation",
                                    "startTime": 0.0,
                                    "duration": 25.0,
                                    "responseStatus": 200
                                }],
                                "resources": []
                            })
                        } else if expr.contains("document.querySelector(sel)") && expr.contains("urlSub") {
                            let n = wait_polls_srv.fetch_add(1, Ordering::SeqCst);
                            if n >= 1 {
                                json!({ "matched": true, "url": "https://cdp.test/ready", "title": "Ready" })
                            } else {
                                json!({ "matched": false, "url": "https://cdp.test/loading", "title": "Loading" })
                            }
                        } else if expr.contains("scrollHeight") {
                            json!({ "found": true, "scrollX": 10.0, "scrollY": 320.0, "scrollHeight": 2400.0 })
                        } else if expr.contains("location.origin") {
                            json!("https://fallback.test")
                        } else {
                            Value::Null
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

        // 1. CacheStorage CDP path + fallback path + put + delete
        let caches = sess.list_cache_storages("https://cdp.test").await.unwrap();
        assert_eq!(caches.len(), 1);
        assert_eq!(caches[0].cache_name, "v1");
        assert_eq!(caches[0].entries[0].content_type, "application/json");

        let fb_caches = sess.list_cache_storages("").await.unwrap();
        assert_eq!(fb_caches.len(), 1);
        assert_eq!(fb_caches[0].cache_name, "fb");

        let put_res = sess
            .put_cache_entry("v1", "https://cdp.test/replaced.json", 200, "application/json", r#"{"ok":true}"#)
            .await
            .unwrap();
        assert_eq!(put_res["verified"], true);
        assert!(sess.delete_cache_entry("v1", "https://cdp.test/replaced.json").await.unwrap());

        // 2. IndexedDB CDP path + JS fallback path
        let dbs = sess.list_indexed_db("https://cdp.test").await.unwrap();
        assert_eq!(dbs.len(), 1);
        assert_eq!(dbs[0].name, "app_db");
        assert_eq!(dbs[0].object_stores[0].indexes, vec!["by_user"]);

        let fb_dbs = sess.list_indexed_db("").await.unwrap();
        assert_eq!(fb_dbs.len(), 1);
        assert_eq!(fb_dbs[0].name, "fallback_db");

        // 3. HAR 1.2 export
        let har = sess.export_har().await.unwrap();
        assert_eq!(har["log"]["version"], "1.2");
        assert_eq!(har["log"]["entries"].as_array().unwrap().len(), 1);

        // 4. Print PDF, wait_for, scroll_page, emulate_media, set_download_dir fallback
        let pdf = sess.print_pdf(true, true).await.unwrap();
        assert_eq!(pdf, "JVBERi0xLjQK");

        let waited = sess
            .wait_for(Some("#ready"), Some("Ready"), Some("/ready"), 2000)
            .await
            .unwrap();
        assert_eq!(waited["matched"], true);
        assert_eq!(waited["url"], "https://cdp.test/ready");
        assert!(wait_polls.load(Ordering::SeqCst) >= 2);

        let scrolled = sess
            .scroll_page(None, Some(320.0), None, None, None)
            .await
            .unwrap();
        assert_eq!(scrolled["scrollY"], 320.0);
        assert_eq!(scrolled["scrollHeight"], 2400.0);

        sess.emulate_media(Some("print"), Some("dark"), Some("reduce"))
            .await
            .unwrap();
        sess.set_download_dir(r"C:\AvkDownloads").await.unwrap();
    }

    #[test]
    fn evaluate_identity_probe_checks_client_hints_platform_color_depth_battery_and_fonts() {
        let mut expected = IdentityComponent::default();
        expected.user_agent = Some(
            "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36"
                .into(),
        );
        expected.sync_client_hints = true;
        expected.is_mobile = true;
        expected.screen_width = Some(390);
        expected.screen_height = Some(844);
        expected.color_depth = Some(30);
        expected.block_battery_api = true;
        expected.font_allowlist = vec!["Roboto".into(), "Noto Sans".into()];

        // 1. All configured fields match -> all_passed == true
        let pass_probe = json!({
            "userAgent": expected.user_agent,
            "userAgentDataMobile": true,
            "userAgentDataPlatform": "Android",
            "screenWidth": 390,
            "screenHeight": 844,
            "colorDepth": 30,
            "batteryBlocked": true,
            "fontUnlistedBlocked": true,
            "fontShieldWrapped": true
        });
        let ok_report = evaluate_identity_probe(&expected, &pass_probe);
        assert!(ok_report.all_passed, "expected all_passed, got {ok_report:?}");
        assert_eq!(ok_report.diff, 0);
        for field in [
            "userAgent",
            "userAgentData.mobile",
            "userAgentData.platform",
            "screen",
            "colorDepth",
            "fontAllowlist",
            "blockBatteryApi",
        ] {
            let item = ok_report
                .items
                .iter()
                .find(|i| i.field == field)
                .unwrap_or_else(|| panic!("missing check item '{field}'"));
            assert_eq!(item.status, "PASS", "expected PASS for '{field}', got {item:?}");
        }

        // 2. Mismatched Client Hints platform, mobile, screen, colorDepth, battery, font shield -> DIFF
        let diff_probe = json!({
            "userAgent": expected.user_agent,
            "userAgentDataMobile": false,
            "userAgentDataPlatform": "Windows",
            "screenWidth": 1920,
            "screenHeight": 1080,
            "colorDepth": 24,
            "batteryBlocked": false,
            "fontUnlistedBlocked": false,
            "fontShieldWrapped": false
        });
        let diff_report = evaluate_identity_probe(&expected, &diff_probe);
        assert!(!diff_report.all_passed);
        assert_eq!(diff_report.diff, 6);
        for field in [
            "userAgentData.mobile",
            "userAgentData.platform",
            "screen",
            "colorDepth",
            "fontAllowlist",
            "blockBatteryApi",
        ] {
            let item = diff_report.items.iter().find(|i| i.field == field).unwrap();
            assert_eq!(item.status, "DIFF", "expected DIFF for '{field}', got {item:?}");
        }
    }

    #[tokio::test]
    async fn cdp_session_verify_identity_and_clear_browsing_data_over_mock_ws() {
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let cleared_cookies_calls = Arc::new(AtomicU64::new(0));
        let cleared_cache_calls = Arc::new(AtomicU64::new(0));
        let cleared_storage_calls = Arc::new(AtomicU64::new(0));
        let js_fallback_calls = Arc::new(AtomicU64::new(0));

        let c_cookies = cleared_cookies_calls.clone();
        let c_cache = cleared_cache_calls.clone();
        let c_storage = cleared_storage_calls.clone();
        let c_fallback = js_fallback_calls.clone();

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
                    "Network.enable" => json!({ "id": id, "result": {} }),
                    "Network.clearBrowserCookies" => {
                        c_cookies.fetch_add(1, Ordering::SeqCst);
                        json!({ "id": id, "result": {} })
                    }
                    "Network.clearBrowserCache" => {
                        c_cache.fetch_add(1, Ordering::SeqCst);
                        json!({ "id": id, "result": {} })
                    }
                    "Storage.clearDataForOrigin" => {
                        let orig = params["origin"].as_str().unwrap_or("");
                        let types = params["storageTypes"].as_str().unwrap_or("");
                        assert_eq!(
                            types,
                            "local_storage,session_storage,indexeddb,cache_storage,websql,service_workers"
                        );
                        if orig == "https://fallback-js.test" {
                            json!({
                                "id": id,
                                "error": { "code": -32000, "message": "Storage domain unavailable" }
                            })
                        } else {
                            c_storage.fetch_add(1, Ordering::SeqCst);
                            json!({ "id": id, "result": {} })
                        }
                    }
                    "Runtime.evaluate" => {
                        let expr = params["expression"].as_str().unwrap_or("");
                        let value = if expr.contains("userAgentDataPlatform")
                            && expr.contains("__avk_unlisted_probe_font__")
                        {
                            json!({
                                "userAgent": "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_5) Chrome/131.0.0.0 Safari/537.36",
                                "userAgentDataMobile": false,
                                "userAgentDataPlatform": "macOS",
                                "timezone": "Asia/Tokyo",
                                "language": "ja-JP",
                                "languages": ["ja-JP", "en-US"],
                                "platform": "MacIntel",
                                "hardwareConcurrency": 8,
                                "deviceMemory": 16,
                                "screenWidth": 2560,
                                "screenHeight": 1440,
                                "colorDepth": 30,
                                "webglVendor": "Apple",
                                "webglRenderer": "Apple M3",
                                "webdriver": false,
                                "batteryBlocked": true,
                                "fontUnlistedBlocked": true,
                                "fontShieldWrapped": true
                            })
                        } else if expr.contains("localStorage.clear()")
                            && expr.contains("sessionStorage.clear()")
                        {
                            c_fallback.fetch_add(1, Ordering::SeqCst);
                            json!(true)
                        } else if expr.contains("location.origin") {
                            json!("https://auto-origin.test")
                        } else {
                            Value::Null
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

        // 1. End-to-end verify_identity over mock WS
        let mut expected = IdentityComponent::default();
        expected.user_agent = Some(
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_5) Chrome/131.0.0.0 Safari/537.36".into(),
        );
        expected.sync_client_hints = true;
        expected.is_mobile = false;
        expected.timezone = Some("Asia/Tokyo".into());
        expected.screen_width = Some(2560);
        expected.screen_height = Some(1440);
        expected.color_depth = Some(30);
        expected.block_battery_api = true;
        expected.font_allowlist = vec!["SF Pro".into()];

        let report = sess.verify_identity(&expected).await.unwrap();
        assert!(report.all_passed, "expected all_passed, got {report:?}");
        assert_eq!(
            report
                .items
                .iter()
                .find(|i| i.field == "userAgentData.platform")
                .unwrap()
                .status,
            "PASS"
        );
        assert_eq!(
            report
                .items
                .iter()
                .find(|i| i.field == "colorDepth")
                .unwrap()
                .status,
            "PASS"
        );

        // 2. clear_browsing_data with explicit origin (cookies + cache + storage)
        let res1 = sess
            .clear_browsing_data(true, true, true, Some("https://cdp.test"))
            .await
            .unwrap();
        assert_eq!(res1["cookies_cleared"], true);
        assert_eq!(res1["cache_cleared"], true);
        assert_eq!(res1["storage_cleared"], true);
        assert_eq!(res1["origin"], "https://cdp.test");

        // 3. clear_browsing_data resolving current location.origin automatically
        let res2 = sess.clear_browsing_data(false, false, true, None).await.unwrap();
        assert_eq!(res2["cookies_cleared"], false);
        assert_eq!(res2["cache_cleared"], false);
        assert_eq!(res2["storage_cleared"], true);
        assert_eq!(res2["origin"], "https://auto-origin.test");

        // 4. clear_browsing_data graceful JS fallback when Storage.clearDataForOrigin fails
        let res3 = sess
            .clear_browsing_data(false, true, true, Some("https://fallback-js.test"))
            .await
            .unwrap();
        assert_eq!(res3["cookies_cleared"], false);
        assert_eq!(res3["cache_cleared"], true);
        assert_eq!(res3["storage_cleared"], true);
        assert_eq!(res3["origin"], "https://fallback-js.test");

        assert_eq!(cleared_cookies_calls.load(Ordering::SeqCst), 1);
        assert_eq!(cleared_cache_calls.load(Ordering::SeqCst), 2);
        assert_eq!(cleared_storage_calls.load(Ordering::SeqCst), 2);
        assert_eq!(js_fallback_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn https_urls_match_rewrite_rule_patterns() {
        assert!(wildcard_match("*", "https://example.com/s/abc123"));
        assert!(wildcard_match("*example.com*", "https://api.example.com/v1/users?id=7"));
        assert!(wildcard_match(
            "https://api.example.com/*",
            "https://api.example.com/v1/users"
        ));
        assert!(!wildcard_match(
            "https://api.example.com/*",
            "http://api.example.com/v1/users"
        ));
        assert!(!wildcard_match("*other.org*", "https://api.example.com/v1/users"));
    }

    #[tokio::test]
    async fn cdp_fetch_interceptor_live_handles_https_and_reloads_rules_immediately() {
        use tokio::net::TcpListener;
        use tokio::sync::mpsc;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<(String, Value)>();
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<Value>();

        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            loop {
                tokio::select! {
                    Some(event_msg) = ev_rx.recv() => {
                        if ws.send(Message::Text(event_msg.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    incoming = ws.next() => {
                        let Some(Ok(msg)) = incoming else { break };
                        let Message::Text(txt) = msg else { continue };
                        let req: Value = serde_json::from_str(&txt).unwrap();
                        let id = req["id"].as_u64().unwrap();
                        let method = req["method"].as_str().unwrap_or("").to_string();
                        let params = req["params"].clone();
                        let _ = cmd_tx.send((method.clone(), params.clone()));

                        let resp = match method.as_str() {
                            "Fetch.getResponseBody" => json!({
                                "id": id,
                                "result": {
                                    "body": "<html><body>Hello HTTPS World</body></html>",
                                    "base64Encoded": false
                                }
                            }),
                            _ => json!({ "id": id, "result": {} }),
                        };
                        if ws.send(Message::Text(resp.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let live_rules: Arc<RwLock<Vec<RewriteRule>>> = Arc::new(RwLock::new(Vec::new()));
        let handle = spawn_cdp_fetch_interceptor_live(
            format!("ws://127.0.0.1:{port}"),
            live_rules.clone(),
        )
        .await
        .unwrap();

        // 1. Verify Fetch.enable subscribes to BOTH Request & Response stages with "*"
        let (m_enable, p_enable) = tokio::time::timeout(Duration::from_secs(3), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(m_enable, "Fetch.enable");
        let patterns = p_enable["patterns"].as_array().unwrap();
        assert_eq!(patterns.len(), 2);
        assert!(patterns
            .iter()
            .any(|p| p["urlPattern"] == "*" && p["requestStage"] == "Request"));
        assert!(patterns
            .iter()
            .any(|p| p["urlPattern"] == "*" && p["requestStage"] == "Response"));

        // 2. With empty rules, HTTPS request passes straight through via Fetch.continueRequest
        ev_tx
            .send(json!({
                "method": "Fetch.requestPaused",
                "params": {
                    "requestId": "req-1",
                    "request": { "url": "https://live.example.com/api", "headers": {} }
                }
            }))
            .unwrap();
        let (m1, p1) = tokio::time::timeout(Duration::from_secs(3), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(m1, "Fetch.continueRequest");
        assert_eq!(p1["requestId"], "req-1");

        // 3. Live-reload rules: add HTTPS full replace_body + disable_cache + response header
        {
            let mut r = RewriteRule::default();
            r.name = "HTTPS Replace Body".into();
            r.url_pattern = "*live.example.com/api*".into();
            r.replace_status = Some(201);
            r.replace_content_type = Some("application/json".into());
            r.replace_body = Some(r#"{"patched":true}"#.into());
            r.disable_cache = true;
            r.set_response_headers
                .insert("X-Avalokite-Live".into(), "yes".into());
            *live_rules.write().await = vec![r];
        }

        ev_tx
            .send(json!({
                "method": "Fetch.requestPaused",
                "params": {
                    "requestId": "req-2",
                    "request": { "url": "https://live.example.com/api?v=2", "headers": {} }
                }
            }))
            .unwrap();
        let (m2, p2) = tokio::time::timeout(Duration::from_secs(3), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(m2, "Fetch.fulfillRequest");
        assert_eq!(p2["requestId"], "req-2");
        assert_eq!(p2["responseCode"], 201);
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(p2["body"].as_str().unwrap())
            .unwrap();
        assert_eq!(String::from_utf8(decoded).unwrap(), r#"{"patched":true}"#);
        let hdrs2 = p2["responseHeaders"].as_array().unwrap();
        assert!(hdrs2
            .iter()
            .any(|h| h["name"] == "X-Avalokite-Live" && h["value"] == "yes"));
        assert!(hdrs2
            .iter()
            .any(|h| h["name"] == "Cache-Control" && h["value"].as_str().unwrap().contains("no-store")));

        // 4. Live-reload rules again: switch to Response-stage body_find/body_replace on HTTPS
        {
            let mut r = RewriteRule::default();
            r.name = "HTTPS Body Replace".into();
            r.url_pattern = "https://live.example.com/page*".into();
            r.body_find = Some("Hello HTTPS World".into());
            r.body_replace = Some("Avalokite Rewritten".into());
            r.set_response_headers
                .insert("X-Stage".into(), "response".into());
            *live_rules.write().await = vec![r];
        }

        ev_tx
            .send(json!({
                "method": "Fetch.requestPaused",
                "params": {
                    "requestId": "req-3",
                    "request": { "url": "https://live.example.com/page", "headers": {} },
                    "responseStatusCode": 200,
                    "responseHeaders": [
                        { "name": "Content-Type", "value": "text/html" },
                        { "name": "Content-Encoding", "value": "gzip" }
                    ]
                }
            }))
            .unwrap();

        let (m3a, p3a) = tokio::time::timeout(Duration::from_secs(3), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(m3a, "Fetch.getResponseBody");
        assert_eq!(p3a["requestId"], "req-3");

        let (m3b, p3b) = tokio::time::timeout(Duration::from_secs(3), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(m3b, "Fetch.fulfillRequest");
        assert_eq!(p3b["requestId"], "req-3");
        let decoded3 = base64::engine::general_purpose::STANDARD
            .decode(p3b["body"].as_str().unwrap())
            .unwrap();
        assert_eq!(
            String::from_utf8(decoded3).unwrap(),
            "<html><body>Avalokite Rewritten</body></html>"
        );
        let hdrs3 = p3b["responseHeaders"].as_array().unwrap();
        assert!(hdrs3
            .iter()
            .any(|h| h["name"] == "X-Stage" && h["value"] == "response"));
        assert!(!hdrs3
            .iter()
            .any(|h| h["name"].as_str().unwrap().eq_ignore_ascii_case("Content-Encoding")));

        handle.abort();
    }

    #[test]
    fn resource_type_blocking_matcher_is_case_insensitive_with_aliases() {
        let blocked = vec![
            "Image".into(),
            "STYLESHEET".into(),
            "font".into(),
            "beacon".into(),
            "WebSocket".into(),
        ];
        assert!(matches_blocked_resource_type("image", &blocked));
        assert!(matches_blocked_resource_type("Image", &blocked));
        assert!(matches_blocked_resource_type("Stylesheet", &blocked));
        assert!(matches_blocked_resource_type("css", &blocked));
        assert!(matches_blocked_resource_type("Font", &blocked));
        assert!(matches_blocked_resource_type("Ping", &blocked));
        assert!(matches_blocked_resource_type("Beacon", &blocked));
        assert!(matches_blocked_resource_type("WebSocket", &blocked));
        assert!(!matches_blocked_resource_type("Document", &blocked));
        assert!(!matches_blocked_resource_type("Script", &blocked));
        assert!(!matches_blocked_resource_type("", &blocked));
    }

    #[tokio::test]
    async fn cdp_fetch_interceptor_v2_blocks_resource_types_on_http_and_https_live() {
        use tokio::net::TcpListener;
        use tokio::sync::mpsc;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<(String, Value)>();
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<Value>();

        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            loop {
                tokio::select! {
                    Some(event_msg) = ev_rx.recv() => {
                        if ws.send(Message::Text(event_msg.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    incoming = ws.next() => {
                        let Some(Ok(msg)) = incoming else { break };
                        let Message::Text(txt) = msg else { continue };
                        let req: Value = serde_json::from_str(&txt).unwrap();
                        let id = req["id"].as_u64().unwrap();
                        let method = req["method"].as_str().unwrap_or("").to_string();
                        let params = req["params"].clone();
                        let _ = cmd_tx.send((method, params));
                        let resp = json!({ "id": id, "result": {} });
                        if ws.send(Message::Text(resp.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let rules: Arc<RwLock<Vec<RewriteRule>>> = Arc::new(RwLock::new(Vec::new()));
        let blocked: Arc<RwLock<Vec<String>>> =
            Arc::new(RwLock::new(vec!["image".into(), "beacon".into()]));

        let handle = spawn_cdp_fetch_interceptor_live_v2(
            format!("ws://127.0.0.1:{port}"),
            rules.clone(),
            blocked.clone(),
        )
        .await
        .unwrap();

        // Drain Fetch.enable
        let (m_en, _) = tokio::time::timeout(Duration::from_secs(3), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(m_en, "Fetch.enable");

        // 1. HTTPS Image -> Fetch.failRequest BlockedByClient
        ev_tx
            .send(json!({
                "method": "Fetch.requestPaused",
                "params": {
                    "requestId": "blk-https-img",
                    "resourceType": "Image",
                    "request": { "url": "https://cdn.example.com/banner.png", "headers": {} }
                }
            }))
            .unwrap();
        let (m1, p1) = tokio::time::timeout(Duration::from_secs(3), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(m1, "Fetch.failRequest");
        assert_eq!(p1["requestId"], "blk-https-img");
        assert_eq!(p1["errorReason"], "BlockedByClient");

        // 2. HTTP Ping (matched by "beacon" alias) -> Fetch.failRequest BlockedByClient
        ev_tx
            .send(json!({
                "method": "Fetch.requestPaused",
                "params": {
                    "requestId": "blk-http-ping",
                    "resourceType": "Ping",
                    "request": { "url": "http://telemetry.example.com/ping", "headers": {} }
                }
            }))
            .unwrap();
        let (m2, p2) = tokio::time::timeout(Duration::from_secs(3), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(m2, "Fetch.failRequest");
        assert_eq!(p2["requestId"], "blk-http-ping");
        assert_eq!(p2["errorReason"], "BlockedByClient");

        // 3. HTTPS Document -> allowed via Fetch.continueRequest
        ev_tx
            .send(json!({
                "method": "Fetch.requestPaused",
                "params": {
                    "requestId": "allow-doc",
                    "resourceType": "Document",
                    "request": { "url": "https://example.com/", "headers": {} }
                }
            }))
            .unwrap();
        let (m3, p3) = tokio::time::timeout(Duration::from_secs(3), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(m3, "Fetch.continueRequest");
        assert_eq!(p3["requestId"], "allow-doc");

        // 4. Live-update blocklist: clear -> next Image passes through
        blocked.write().await.clear();
        ev_tx
            .send(json!({
                "method": "Fetch.requestPaused",
                "params": {
                    "requestId": "allow-img-after-clear",
                    "resourceType": "Image",
                    "request": { "url": "https://cdn.example.com/logo.png", "headers": {} }
                }
            }))
            .unwrap();
        let (m4, p4) = tokio::time::timeout(Duration::from_secs(3), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(m4, "Fetch.continueRequest");
        assert_eq!(p4["requestId"], "allow-img-after-clear");

        handle.abort();
    }

    #[tokio::test]
    async fn cdp_session_activate_tab_sends_bring_to_front() {
        use tokio::net::TcpListener;
        use tokio::sync::mpsc;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();

        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                let Message::Text(txt) = msg else { continue };
                let req: Value = serde_json::from_str(&txt).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap_or("").to_string();
                let _ = tx.send(method);
                let resp = json!({ "id": id, "result": {} });
                ws.send(Message::Text(resp.to_string().into())).await.unwrap();
            }
        });

        let sess = CdpSession::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .unwrap();
        sess.activate_tab().await.unwrap();

        let mut methods = Vec::new();
        while let Ok(m) = rx.try_recv() {
            methods.push(m);
        }
        assert!(methods.iter().any(|m| m == "Page.bringToFront"));
    }
}
