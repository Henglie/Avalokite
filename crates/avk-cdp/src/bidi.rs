//! Native async W3C WebDriver BiDi WebSocket client for Gecko / Firefox (zero geckodriver, zero Win32).
//!
//! Connects directly to Firefox's native WebDriver BiDi endpoint at
//! `ws://127.0.0.1:<port>/session` when launched with `-no-remote -profile <dir>
//! --remote-debugging-port=<port>` and `user_pref("remote.active-protocols", 1);`.
//!
//! Mirrors [`crate::CdpSession`] semantics so `avk-runtime` can drive Firefox tabs,
//! cookies, preload scripts, JS evaluation, screenshots, storage, prompts, AI extraction,
//! and semantic freeze/thaw snapshots uniformly alongside Chromium.

use crate::extract::{
    normalize_strip_mode, truncate_markdown_utf8, MarkdownDumpResult, StructuredDataReport,
};
use crate::CdpTargetInfo;
use avk_core::error::{AvkError, Result};
use avk_core::model::{CapturedTab, OriginStorage, SemanticState};
use base64::Engine;
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Number, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::{broadcast, oneshot, Mutex};
use tokio_tungstenite::tungstenite::Message;

/// Metadata negotiated during W3C WebDriver BiDi `session.new`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BidiSessionInfo {
    pub port: u16,
    pub session_id: String,
    pub browser_name: String,
    pub browser_version: String,
    pub capabilities: Value,
}

/// Asynchronous server-pushed W3C WebDriver BiDi event (`{"type": "event", ...}`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BidiEvent {
    pub method: String,
    pub params: Value,
}

/// Recursively decode a W3C WebDriver BiDi `script.RemoteValue` into a plain `serde_json::Value`.
///
/// Special JS number encodings defined by the W3C BiDi specification are handled cleanly:
/// - `"-0"` decodes to numeric `0`
/// - `"NaN"`, `"Infinity"`, and `"-Infinity"` are preserved as string markers (since JSON has no NaN/Inf)
/// - `"bigint"` values fitting in `i64`/`u64` decode to JSON numbers; wider values remain strings
/// - `"array"` / `"set"` decode recursively into JSON arrays
/// - `"object"` / `"map"` decode `[[key, value], ...]` pairs recursively into JSON objects
pub fn decode_bidi_remote_value(val: &Value) -> Value {
    let Some(obj) = val.as_object() else {
        return val.clone();
    };
    let Some(ty) = obj.get("type").and_then(|v| v.as_str()) else {
        return val.clone();
    };

    match ty {
        "undefined" | "null" => Value::Null,
        "string" => Value::String(
            obj.get("value")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        ),
        "boolean" => Value::Bool(
            obj.get("value")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        ),
        "number" => match obj.get("value") {
            Some(Value::Number(n)) => Value::Number(n.clone()),
            Some(Value::String(s)) => match s.as_str() {
                "-0" => json!(0),
                "NaN" | "Infinity" | "-Infinity" => Value::String(s.clone()),
                other => {
                    if let Ok(i) = other.parse::<i64>() {
                        json!(i)
                    } else if let Ok(f) = other.parse::<f64>() {
                        Number::from_f64(f)
                            .map(Value::Number)
                            .unwrap_or_else(|| Value::String(s.clone()))
                    } else {
                        Value::String(s.clone())
                    }
                }
            },
            _ => Value::Null,
        },
        "bigint" => match obj.get("value") {
            Some(Value::String(s)) => {
                if let Ok(i) = s.parse::<i64>() {
                    json!(i)
                } else if let Ok(u) = s.parse::<u64>() {
                    json!(u)
                } else {
                    Value::String(s.clone())
                }
            }
            Some(Value::Number(n)) => Value::Number(n.clone()),
            _ => Value::Null,
        },
        "array" | "set" => match obj.get("value").and_then(|v| v.as_array()) {
            Some(arr) => Value::Array(arr.iter().map(decode_bidi_remote_value).collect()),
            None => Value::Array(Vec::new()),
        },
        "object" | "map" => match obj.get("value") {
            Some(Value::Array(pairs)) => {
                let mut out = Map::with_capacity(pairs.len());
                for pair in pairs {
                    let Some(entry) = pair.as_array() else {
                        continue;
                    };
                    if entry.len() < 2 {
                        continue;
                    }
                    let key = match &entry[0] {
                        Value::String(s) => s.clone(),
                        other => match decode_bidi_remote_value(other) {
                            Value::String(s) => s,
                            Value::Null => "null".to_string(),
                            decoded => decoded.to_string(),
                        },
                    };
                    out.insert(key, decode_bidi_remote_value(&entry[1]));
                }
                Value::Object(out)
            }
            Some(Value::Object(map)) => {
                let mut out = Map::with_capacity(map.len());
                for (k, v) in map {
                    out.insert(k.clone(), decode_bidi_remote_value(v));
                }
                Value::Object(out)
            }
            _ => Value::Object(Map::new()),
        },
        "date" => obj.get("value").cloned().unwrap_or(Value::Null),
        _ => obj.get("value").cloned().unwrap_or_else(|| val.clone()),
    }
}

/// Convert a W3C WebDriver BiDi `network.Cookie` JSON object into Avalokite's canonical
/// CDP-compatible cookie JSON object (`name`, `value`, `domain`, `path`, `httpOnly`,
/// `secure`, optional `expires` float seconds, optional `sameSite` `"Strict"|"Lax"|"None"`).
pub fn parse_bidi_cookie(raw: &Value) -> Option<Value> {
    let name = raw
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;

    let value = match raw.get("value") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(vobj)) => {
            let vtype = vobj
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("string");
            let raw_v = vobj.get("value").and_then(|v| v.as_str()).unwrap_or("");
            if vtype.eq_ignore_ascii_case("base64") {
                base64::engine::general_purpose::STANDARD
                    .decode(raw_v)
                    .map(|bytes| String::from_utf8_lossy(&bytes).to_string())
                    .unwrap_or_else(|_| raw_v.to_string())
            } else {
                raw_v.to_string()
            }
        }
        _ => String::new(),
    };

    let domain = raw
        .get("domain")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let path = raw
        .get("path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("/")
        .to_string();
    let http_only = raw
        .get("httpOnly")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let secure = raw.get("secure").and_then(|v| v.as_bool()).unwrap_or(false);

    let mut out = json!({
        "name": name,
        "value": value,
        "domain": domain,
        "path": path,
        "httpOnly": http_only,
        "secure": secure,
    });

    if let Some(exp) = raw
        .get("expiry")
        .or_else(|| raw.get("expires"))
        .and_then(|v| v.as_f64())
        .filter(|e| e.is_finite() && *e > 0.0)
    {
        out["expires"] = json!(exp);
    }

    if let Some(ss) = raw.get("sameSite").and_then(|v| v.as_str()) {
        match ss.trim().to_ascii_lowercase().as_str() {
            "strict" => out["sameSite"] = json!("Strict"),
            "lax" => out["sameSite"] = json!("Lax"),
            "none" => out["sameSite"] = json!("None"),
            _ => {}
        }
    }

    if let Some(sz) = raw.get("size").and_then(|v| v.as_u64()) {
        out["size"] = json!(sz);
    }

    Some(out)
}

/// Convert a CDP-compatible (or already BiDi-shaped) cookie JSON object into a W3C WebDriver BiDi
/// `storage.PartialCookie` payload suitable for `storage.setCookie`.
pub fn format_bidi_partial_cookie(cookie: &Value) -> Result<Value> {
    let name = cookie
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AvkError::InvalidArg("cookie name must not be empty".into()))?;

    let bytes_value = match cookie.get("value") {
        Some(Value::Object(vobj))
            if vobj.get("type").and_then(|v| v.as_str()).is_some()
                && vobj.get("value").and_then(|v| v.as_str()).is_some() =>
        {
            json!({
                "type": vobj.get("type").and_then(|v| v.as_str()).unwrap_or("string"),
                "value": vobj.get("value").and_then(|v| v.as_str()).unwrap_or("")
            })
        }
        Some(Value::String(s)) => json!({ "type": "string", "value": s }),
        _ => json!({ "type": "string", "value": "" }),
    };

    let domain = cookie
        .get("domain")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(|| {
            cookie
                .get("url")
                .and_then(|v| v.as_str())
                .and_then(extract_host_from_url)
        })
        .ok_or_else(|| {
            AvkError::InvalidArg(
                "cookie domain (or url) is required for WebDriver BiDi storage.setCookie".into(),
            )
        })?;

    let path = cookie
        .get("path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("/");
    let http_only = cookie
        .get("httpOnly")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let secure = cookie
        .get("secure")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let mut partial = json!({
        "name": name,
        "value": bytes_value,
        "domain": domain,
        "path": path,
        "httpOnly": http_only,
        "secure": secure,
    });

    if let Some(ss) = cookie.get("sameSite").and_then(|v| v.as_str()) {
        match ss.trim().to_ascii_lowercase().as_str() {
            "strict" => partial["sameSite"] = json!("strict"),
            "lax" => partial["sameSite"] = json!("lax"),
            "none" => partial["sameSite"] = json!("none"),
            "default" => partial["sameSite"] = json!("default"),
            _ => {}
        }
    }

    let expiry_opt = cookie
        .get("expiry")
        .or_else(|| cookie.get("expires"))
        .and_then(|v| {
            v.as_u64().filter(|&n| n > 0).or_else(|| {
                v.as_f64()
                    .filter(|e| e.is_finite() && *e > 0.0)
                    .map(|e| e.floor() as u64)
            })
        });
    if let Some(expiry) = expiry_opt {
        partial["expiry"] = json!(expiry);
    }

    Ok(partial)
}

fn extract_host_from_url(url: &str) -> Option<String> {
    let rest = url
        .trim()
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or_else(|| url.trim());
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or(authority).trim();
    if host_port.is_empty() {
        return None;
    }
    let host = if let Some(after_open) = host_port.strip_prefix('[') {
        after_open.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    let trimmed = host.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Active multiplexed async WebSocket client speaking W3C WebDriver BiDi.
pub struct BidiSession {
    info: BidiSessionInfo,
    next_id: AtomicU64,
    tx: Mutex<
        futures_util::stream::SplitSink<
            tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
            Message,
        >,
    >,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>>,
    events_tx: broadcast::Sender<BidiEvent>,
    reader_task: tokio::task::JoinHandle<()>,
}

impl Drop for BidiSession {
    fn drop(&mut self) {
        self.reader_task.abort();
    }
}

/// Poll `ws://127.0.0.1:<port>/session` and establish a W3C WebDriver BiDi session until `timeout`.
pub async fn wait_for_bidi(port: u16, timeout: Duration) -> Result<Arc<BidiSession>> {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut last_err = String::from("connection refused");

    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err(AvkError::Runtime(format!(
                "timed out waiting for WebDriver BiDi on 127.0.0.1:{port}: {last_err}"
            )));
        }
        let remaining = deadline.saturating_duration_since(now);
        match tokio::time::timeout(remaining, BidiSession::connect(port)).await {
            Ok(Ok(sess)) => return Ok(sess),
            Ok(Err(e)) => {
                last_err = e.to_string();
            }
            Err(_) => {
                return Err(AvkError::Runtime(format!(
                    "timed out waiting for WebDriver BiDi on 127.0.0.1:{port}: {last_err}"
                )));
            }
        }
        let sleep_for = Duration::from_millis(120)
            .min(deadline.saturating_duration_since(tokio::time::Instant::now()));
        if sleep_for.is_zero() {
            return Err(AvkError::Runtime(format!(
                "timed out waiting for WebDriver BiDi on 127.0.0.1:{port}: {last_err}"
            )));
        }
        tokio::time::sleep(sleep_for).await;
    }
}

impl BidiSession {
    /// Connect to Firefox's native W3C WebDriver BiDi endpoint on `ws://127.0.0.1:<port>/session`.
    pub async fn connect(port: u16) -> Result<Arc<Self>> {
        let ws_url = format!("ws://127.0.0.1:{port}/session");
        Self::connect_url(&ws_url, port).await
    }

    /// Connect to an explicit WebDriver BiDi WebSocket URL and run the `session.new` handshake.
    pub async fn connect_url(ws_url: &str, port: u16) -> Result<Arc<Self>> {
        let (ws, _) = tokio::time::timeout(
            Duration::from_secs(5),
            tokio_tungstenite::connect_async(ws_url),
        )
        .await
        .map_err(|_| AvkError::Runtime(format!("BiDi WebSocket timeout: {ws_url}")))?
        .map_err(|e| AvkError::Runtime(format!("BiDi WebSocket error: {e}")))?;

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
                        let msg_type = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        if msg_type == "error"
                            || (val.get("error").is_some() && val.get("result").is_none())
                        {
                            let err_code = val
                                .get("error")
                                .and_then(|v| v.as_str())
                                .unwrap_or("unknown error");
                            let err_msg = val
                                .get("message")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            let detail = if err_msg.is_empty() {
                                format!("BiDi error: {err_code}")
                            } else {
                                format!("BiDi error ({err_code}): {err_msg}")
                            };
                            let _ = tx.send(Err(AvkError::Runtime(detail)));
                        } else {
                            let _ = tx.send(Ok(val.get("result").cloned().unwrap_or(json!({}))));
                        }
                    }
                } else if let Some(method) = val.get("method").and_then(|v| v.as_str()) {
                    let _ = events_clone.send(BidiEvent {
                        method: method.to_string(),
                        params: val.get("params").cloned().unwrap_or(json!({})),
                    });
                }
            }
            let mut map = pending_clone.lock().await;
            for (_, tx) in map.drain() {
                let _ = tx.send(Err(AvkError::Runtime("BiDi session closed".into())));
            }
        });

        let mut sess = Self {
            info: BidiSessionInfo {
                port,
                session_id: String::new(),
                browser_name: String::new(),
                browser_version: String::new(),
                capabilities: json!({}),
            },
            next_id: AtomicU64::new(1),
            tx: Mutex::new(sink),
            pending,
            events_tx,
            reader_task,
        };

        let res = sess
            .send("session.new", json!({ "capabilities": {} }))
            .await?;
        let session_id = res
            .get("sessionId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let capabilities = res
            .get("capabilities")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let browser_name = capabilities
            .get("browserName")
            .and_then(|v| v.as_str())
            .unwrap_or("gecko")
            .to_string();
        let browser_version = capabilities
            .get("browserVersion")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        sess.info = BidiSessionInfo {
            port,
            session_id,
            browser_name,
            browser_version,
            capabilities,
        };

        Ok(Arc::new(sess))
    }

    /// Return the negotiated BiDi session metadata.
    pub fn info(&self) -> &BidiSessionInfo {
        &self.info
    }

    /// Subscribe to asynchronous W3C WebDriver BiDi events pushed over this session.
    pub fn subscribe(&self) -> broadcast::Receiver<BidiEvent> {
        self.events_tx.subscribe()
    }

    /// Send a raw W3C WebDriver BiDi command and await its correlated response (15s RPC timeout).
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
            if let Err(e) = sink.send(Message::Text(payload.to_string().into())).await {
                self.pending.lock().await.remove(&id);
                return Err(AvkError::Runtime(format!("BiDi send failed: {e}")));
            }
        }

        match tokio::time::timeout(Duration::from_secs(15), rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(AvkError::Runtime(format!(
                "BiDi channel dropped for {method}"
            ))),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(AvkError::Runtime(format!(
                    "BiDi timeout waiting for {method}"
                )))
            }
        }
    }

    /// Gracefully terminate the W3C WebDriver BiDi session (`session.end`).
    pub async fn end_session(&self) -> Result<()> {
        let _ = self.send("session.end", json!({})).await?;
        Ok(())
    }

    // ─── High-Level Browser Control (Mirroring CdpSession) ──────────────────

    /// List top-level browsing contexts (tabs) via `browsingContext.getTree`, enriching each
    /// with a lightweight `document.title` probe via `script.evaluate`.
    pub async fn list_tabs(&self) -> Result<Vec<CdpTargetInfo>> {
        let tree = self.send("browsingContext.getTree", json!({})).await?;
        let contexts = tree
            .get("contexts")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let ws_url = format!("ws://127.0.0.1:{}/session", self.info.port);
        let mut out = Vec::with_capacity(contexts.len());

        for ctx in contexts {
            let Some(ctx_id) = ctx.get("context").and_then(|v| v.as_str()) else {
                continue;
            };
            let url = ctx
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let title = self
                .eval_js(
                    ctx_id,
                    "typeof document !== 'undefined' ? (document.title || '') : ''",
                )
                .await
                .ok()
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_default();

            out.push(CdpTargetInfo {
                id: ctx_id.to_string(),
                target_type: "page".to_string(),
                title,
                url,
                ws_url: Some(ws_url.clone()),
            });
        }
        Ok(out)
    }

    /// Return the first top-level browsing context ID.
    pub async fn default_context(&self) -> Result<String> {
        let tree = self.send("browsingContext.getTree", json!({})).await?;
        tree.get("contexts")
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.first())
            .and_then(|ctx| ctx.get("context"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| {
                AvkError::NotFound(format!(
                    "no top-level browsing context on BiDi port {}",
                    self.info.port
                ))
            })
    }

    /// Open a new tab via `browsingContext.create` and navigate if `url` is non-empty and not `about:blank`.
    pub async fn open_tab(&self, url: &str) -> Result<CdpTargetInfo> {
        let created = self
            .send("browsingContext.create", json!({ "type": "tab" }))
            .await?;
        let context_id = created
            .get("context")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| {
                AvkError::Runtime("BiDi browsingContext.create missing context id".into())
            })?;

        let trimmed = url.trim();
        let mut final_url = if trimmed.is_empty() {
            "about:blank".to_string()
        } else {
            trimmed.to_string()
        };

        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("about:blank") {
            let nav = self.navigate(&context_id, trimmed, "complete").await?;
            if let Some(u) = nav.get("url").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                final_url = u.to_string();
            }
        }

        let title = self
            .eval_js(
                &context_id,
                "typeof document !== 'undefined' ? (document.title || '') : ''",
            )
            .await
            .ok()
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_default();

        Ok(CdpTargetInfo {
            id: context_id,
            target_type: "page".to_string(),
            title,
            url: final_url,
            ws_url: Some(format!("ws://127.0.0.1:{}/session", self.info.port)),
        })
    }

    /// Close a tab / browsing context via `browsingContext.close`.
    pub async fn close_tab(&self, context_id: &str) -> Result<()> {
        let _ = self
            .send("browsingContext.close", json!({ "context": context_id }))
            .await?;
        Ok(())
    }

    /// Focus / activate a tab / browsing context via `browsingContext.activate`.
    pub async fn activate_tab(&self, context_id: &str) -> Result<()> {
        let _ = self
            .send("browsingContext.activate", json!({ "context": context_id }))
            .await?;
        Ok(())
    }

    /// Navigate a browsing context via `browsingContext.navigate` (`wait` defaults to `"complete"`).
    pub async fn navigate(&self, context_id: &str, url: &str, wait: &str) -> Result<Value> {
        let wait_mode = match wait.trim().to_ascii_lowercase().as_str() {
            "none" => "none",
            "interactive" => "interactive",
            _ => "complete",
        };
        self.send(
            "browsingContext.navigate",
            json!({
                "context": context_id,
                "url": url,
                "wait": wait_mode,
            }),
        )
        .await
    }

    /// Evaluate a JavaScript expression inside `context_id` via `script.evaluate`, awaiting promises
    /// and decoding the W3C BiDi `RemoteValue` into a plain `serde_json::Value`.
    pub async fn eval_js(&self, context_id: &str, expression: &str) -> Result<Value> {
        let res = self
            .send(
                "script.evaluate",
                json!({
                    "expression": expression,
                    "target": { "context": context_id },
                    "awaitPromise": true,
                    "resultOwnership": "none",
                }),
            )
            .await?;

        if res.get("type").and_then(|v| v.as_str()) == Some("exception")
            || res.get("exceptionDetails").is_some()
        {
            let detail = res
                .pointer("/exceptionDetails/text")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| res.get("exceptionDetails").map(|v| v.to_string()))
                .unwrap_or_else(|| "JavaScript exception".to_string());
            return Err(AvkError::Runtime(format!("BiDi JS exception: {detail}")));
        }

        Ok(res
            .get("result")
            .map(decode_bidi_remote_value)
            .unwrap_or(Value::Null))
    }

    /// Register a document-start preload script via `script.addPreloadScript`, returning its script ID.
    pub async fn add_preload_script(&self, js_body: &str) -> Result<String> {
        if js_body.trim().is_empty() {
            return Err(AvkError::InvalidArg(
                "preload script body must not be empty".into(),
            ));
        }
        let fn_decl = format!("() => {{\n{js_body}\n}}");
        let res = self
            .send(
                "script.addPreloadScript",
                json!({ "functionDeclaration": fn_decl }),
            )
            .await?;
        res.get("script")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| {
                AvkError::Runtime("BiDi script.addPreloadScript response missing script id".into())
            })
    }

    /// Retrieve all browser cookies via `storage.getCookies`, normalized to CDP-compatible JSON objects.
    pub async fn get_all_cookies(&self) -> Result<Vec<Value>> {
        let res = self.send("storage.getCookies", json!({})).await?;
        let raw_list = res
            .get("cookies")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(raw_list
            .iter()
            .filter_map(parse_bidi_cookie)
            .collect())
    }

    /// Set a single cookie via `storage.setCookie` (accepts CDP-format or BiDi-format JSON objects).
    pub async fn set_cookie(&self, cookie: &Value) -> Result<()> {
        let partial = format_bidi_partial_cookie(cookie)?;
        let _ = self
            .send("storage.setCookie", json!({ "cookie": partial }))
            .await?;
        Ok(())
    }

    /// Set multiple cookies via `storage.setCookie`, returning the count of cookies applied.
    pub async fn set_cookies(&self, cookies: &[Value]) -> Result<usize> {
        let mut ok = 0usize;
        for c in cookies {
            if self.set_cookie(c).await.is_ok() {
                ok += 1;
            }
        }
        Ok(ok)
    }

    /// Delete matching cookies via `storage.deleteCookies`.
    pub async fn delete_cookies(&self, name: &str, domain: Option<&str>) -> Result<()> {
        let trimmed_name = name.trim();
        if trimmed_name.is_empty() {
            return Err(AvkError::InvalidArg("cookie name must not be empty".into()));
        }
        let mut filter = json!({ "name": trimmed_name });
        if let Some(d) = domain.map(str::trim).filter(|s| !s.is_empty()) {
            filter["domain"] = json!(d);
        }
        let _ = self
            .send("storage.deleteCookies", json!({ "filter": filter }))
            .await?;
        Ok(())
    }

    /// Capture a PNG screenshot of `context_id` as a base64 string via `browsingContext.captureScreenshot`.
    pub async fn capture_screenshot(&self, context_id: &str) -> Result<String> {
        let res = self
            .send(
                "browsingContext.captureScreenshot",
                json!({ "context": context_id }),
            )
            .await?;
        res.get("data")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| {
                AvkError::Runtime("BiDi captureScreenshot response missing data".into())
            })
    }

    /// Read `localStorage` and `sessionStorage` for the active document in `context_id`.
    pub async fn get_storage(&self, context_id: &str) -> Result<OriginStorage> {
        let val = self
            .eval_js(
                context_id,
                r#"(() => {
  const ls = {}, ss = {};
  try { for (let i = 0; i < localStorage.length; i++) { const k = localStorage.key(i); ls[k] = localStorage.getItem(k); } } catch (_) {}
  try { for (let i = 0; i < sessionStorage.length; i++) { const k = sessionStorage.key(i); ss[k] = sessionStorage.getItem(k); } } catch (_) {}
  return { origin: (typeof location !== 'undefined' && location.origin) ? location.origin : '', local_storage: ls, session_storage: ss };
})()"#,
            )
            .await?;
        Ok(serde_json::from_value(val).unwrap_or(OriginStorage {
            origin: String::new(),
            local_storage: BTreeMap::new(),
            session_storage: BTreeMap::new(),
        }))
    }

    /// Set a single `localStorage` or `sessionStorage` entry in `context_id`.
    pub async fn set_storage_item(
        &self,
        context_id: &str,
        kind: &str,
        key: &str,
        value: &str,
    ) -> Result<()> {
        let target = if kind.eq_ignore_ascii_case("session") {
            "sessionStorage"
        } else {
            "localStorage"
        };
        let k = serde_json::to_string(key)?;
        let v = serde_json::to_string(value)?;
        let _ = self
            .eval_js(context_id, &format!("{target}.setItem({k}, {v})"))
            .await?;
        Ok(())
    }

    /// Handle an open alert / confirm / prompt / beforeunload dialog via `browsingContext.handleUserPrompt`.
    pub async fn handle_user_prompt(
        &self,
        context_id: &str,
        accept: bool,
        user_text: Option<&str>,
    ) -> Result<Value> {
        let mut params = json!({
            "context": context_id,
            "accept": accept,
        });
        if let Some(txt) = user_text {
            params["userText"] = json!(txt);
        }
        let _ = self
            .send("browsingContext.handleUserPrompt", params)
            .await?;
        Ok(json!({
            "ok": true,
            "context": context_id,
            "accept": accept,
            "user_text": user_text,
        }))
    }

    /// Inspect live page state (`{ url, title, http_status, ready_state }`) in `context_id`.
    pub async fn page_state(&self, context_id: &str) -> Result<Value> {
        let val = self
            .eval_js(
                context_id,
                r#"(() => {
  const url = (typeof location !== 'undefined' && location.href) ? location.href : '';
  const title = (typeof document !== 'undefined' && document.title) ? document.title : '';
  const ready_state = (typeof document !== 'undefined' && document.readyState) ? document.readyState : 'complete';
  let http_status = null;
  try {
    if (typeof performance !== 'undefined' && typeof performance.getEntriesByType === 'function') {
      const navs = performance.getEntriesByType('navigation');
      if (navs && navs.length > 0 && typeof navs[0].responseStatus === 'number' && navs[0].responseStatus > 0) {
        http_status = navs[0].responseStatus;
      }
    }
  } catch (_) {}
  return { url, title, http_status, ready_state };
})()"#,
            )
            .await?;
        Ok(json!({
            "url": val.get("url").and_then(|v| v.as_str()).unwrap_or(""),
            "title": val.get("title").and_then(|v| v.as_str()).unwrap_or(""),
            "http_status": val.get("http_status").cloned().unwrap_or(Value::Null),
            "ready_state": val.get("ready_state").and_then(|v| v.as_str()).unwrap_or("complete"),
        }))
    }

    /// Non-mutating DOM-to-Markdown dump in `context_id` with Shadow DOM and `<slot>` traversal,
    /// clutter/shell/none pruning with short-page fallback, and UTF-8 safe truncation.
    pub async fn dump_markdown(
        &self,
        context_id: &str,
        strip_mode: &str,
        selector: Option<&str>,
        max_bytes: usize,
    ) -> Result<MarkdownDumpResult> {
        let mode = normalize_strip_mode(strip_mode);
        let budget = if max_bytes == 0 {
            65_536
        } else {
            max_bytes.clamp(512, 524_288)
        };
        let sel = selector.filter(|s| !s.trim().is_empty());
        let mode_j = serde_json::to_string(mode)?;
        let sel_j = serde_json::to_string(&sel)?;

        let js = format!(
            r#"(() => {{
  const reqMode = {mode_j};
  const sel = {sel_j};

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
      return collapseInline(node.nodeValue || '');
    }}
    if (node.nodeType !== 1) return '';

    const el = node;
    const tag = (el.tagName || '').toLowerCase();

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

        let val = self.eval_js(context_id, &js).await?;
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
    pub async fn extract_structured_data(
        &self,
        context_id: &str,
    ) -> Result<StructuredDataReport> {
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

        let val = self.eval_js(context_id, js).await?;
        Ok(serde_json::from_value(val)?)
    }

    /// Capture full semantic state (tabs with scroll positions, all cookies, per-origin
    /// `localStorage` and `sessionStorage`) across all top-level browsing contexts.
    pub async fn capture_semantic_state(&self) -> Result<SemanticState> {
        let tree = self.send("browsingContext.getTree", json!({})).await?;
        let contexts = tree
            .get("contexts")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let cookies = self.get_all_cookies().await.unwrap_or_default();
        let mut captured_tabs = Vec::with_capacity(contexts.len());
        let mut storage_list = Vec::new();
        let mut seen_origins: HashSet<String> = HashSet::new();

        for ctx in contexts {
            let Some(ctx_id) = ctx.get("context").and_then(|v| v.as_str()) else {
                continue;
            };
            let url = ctx
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            let meta = self
                .eval_js(
                    ctx_id,
                    r#"(() => ({
  title: (typeof document !== 'undefined' && document.title) ? document.title : '',
  scroll_x: (typeof window !== 'undefined' && window.scrollX) ? window.scrollX : 0,
  scroll_y: (typeof window !== 'undefined' && window.scrollY) ? window.scrollY : 0
}))()"#,
                )
                .await
                .unwrap_or_else(|_| json!({ "title": "", "scroll_x": 0.0, "scroll_y": 0.0 }));

            captured_tabs.push(CapturedTab {
                url: url.clone(),
                title: meta
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                scroll_x: meta.get("scroll_x").and_then(|v| v.as_f64()).unwrap_or(0.0),
                scroll_y: meta.get("scroll_y").and_then(|v| v.as_f64()).unwrap_or(0.0),
            });

            if url.starts_with("http://") || url.starts_with("https://") {
                if let Ok(st) = self.get_storage(ctx_id).await {
                    if !st.origin.is_empty()
                        && (!st.local_storage.is_empty() || !st.session_storage.is_empty())
                        && seen_origins.insert(st.origin.clone())
                    {
                        storage_list.push(st);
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

    /// Restore semantic state (cookies, tabs, scroll positions, per-origin `localStorage` and
    /// `sessionStorage`) into this live WebDriver BiDi browser session.
    pub async fn restore_semantic_state(&self, state: &SemanticState) -> Result<Value> {
        let cookies_restored = self.set_cookies(&state.cookies).await?;
        let existing_default = self.default_context().await.ok();
        let mut tabs_opened = 0usize;
        let mut storage_restored = 0usize;

        for tab in &state.tabs {
            if tab.url.is_empty() || tab.url.eq_ignore_ascii_case("about:blank") {
                continue;
            }

            let target_ctx = if tabs_opened == 0 {
                if let Some(ref ctx_id) = existing_default {
                    let _ = self.navigate(ctx_id, &tab.url, "complete").await;
                    Some(ctx_id.clone())
                } else {
                    self.open_tab(&tab.url).await.ok().map(|t| t.id)
                }
            } else {
                self.open_tab(&tab.url).await.ok().map(|t| t.id)
            };

            tabs_opened += 1;

            let Some(ctx_id) = target_ctx else {
                continue;
            };

            if tab.scroll_x != 0.0 || tab.scroll_y != 0.0 {
                let _ = self
                    .eval_js(
                        &ctx_id,
                        &format!("window.scrollTo({}, {})", tab.scroll_x, tab.scroll_y),
                    )
                    .await;
            }

            for st in &state.storage {
                if !st.origin.is_empty() && tab.url.starts_with(&st.origin) {
                    for (k, v) in &st.local_storage {
                        let _ = self.set_storage_item(&ctx_id, "local", k, v).await;
                    }
                    for (k, v) in &st.session_storage {
                        let _ = self.set_storage_item(&ctx_id, "session", k, v).await;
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::MARKDOWN_TRUNCATED_SUFFIX;
    use tokio::net::TcpListener;

    /// Helper to encode a plain JSON `Value` into a W3C WebDriver BiDi `script.RemoteValue`
    /// for realistic mock-server responses.
    fn encode_remote_value(v: &Value) -> Value {
        match v {
            Value::Null => json!({ "type": "null" }),
            Value::Bool(b) => json!({ "type": "boolean", "value": b }),
            Value::Number(n) => json!({ "type": "number", "value": n }),
            Value::String(s) => json!({ "type": "string", "value": s }),
            Value::Array(arr) => json!({
                "type": "array",
                "value": arr.iter().map(encode_remote_value).collect::<Vec<_>>()
            }),
            Value::Object(map) => {
                let pairs: Vec<Value> = map
                    .iter()
                    .map(|(k, val)| json!([k, encode_remote_value(val)]))
                    .collect();
                json!({ "type": "object", "value": pairs })
            }
        }
    }

    #[test]
    fn decode_bidi_remote_value_handles_primitives_special_numbers_and_nested_collections() {
        assert_eq!(decode_bidi_remote_value(&json!({ "type": "undefined" })), Value::Null);
        assert_eq!(decode_bidi_remote_value(&json!({ "type": "null" })), Value::Null);
        assert_eq!(
            decode_bidi_remote_value(&json!({ "type": "string", "value": "Avalokite" })),
            json!("Avalokite")
        );
        assert_eq!(
            decode_bidi_remote_value(&json!({ "type": "boolean", "value": true })),
            json!(true)
        );
        assert_eq!(
            decode_bidi_remote_value(&json!({ "type": "number", "value": 42 })),
            json!(42)
        );
        assert_eq!(
            decode_bidi_remote_value(&json!({ "type": "number", "value": 3.5 })),
            json!(3.5)
        );

        // Special JS number encodings
        let neg_zero = decode_bidi_remote_value(&json!({ "type": "number", "value": "-0" }));
        assert_eq!(neg_zero.as_i64(), Some(0));
        assert_eq!(neg_zero.as_f64(), Some(0.0));
        assert_eq!(
            decode_bidi_remote_value(&json!({ "type": "number", "value": "NaN" })),
            json!("NaN")
        );
        assert_eq!(
            decode_bidi_remote_value(&json!({ "type": "number", "value": "Infinity" })),
            json!("Infinity")
        );
        assert_eq!(
            decode_bidi_remote_value(&json!({ "type": "number", "value": "-Infinity" })),
            json!("-Infinity")
        );

        // BigInt in-range vs arbitrary-precision
        assert_eq!(
            decode_bidi_remote_value(&json!({ "type": "bigint", "value": "9007199254740993" })),
            json!(9007199254740993_i64)
        );
        assert_eq!(
            decode_bidi_remote_value(&json!({ "type": "bigint", "value": "99999999999999999999999999" })),
            json!("99999999999999999999999999")
        );

        // Array + Set + Object + Map with raw and RemoteValue keys
        let complex = json!({
            "type": "object",
            "value": [
                ["title", { "type": "string", "value": "Gecko Page" }],
                [{ "type": "string", "value": "tags" }, {
                    "type": "set",
                    "value": [
                        { "type": "string", "value": "bidi" },
                        { "type": "number", "value": 153 }
                    ]
                }],
                ["scores", {
                    "type": "map",
                    "value": [
                        [{ "type": "number", "value": 1 }, { "type": "boolean", "value": true }],
                        [{ "type": "string", "value": "nested" }, {
                            "type": "array",
                            "value": [{ "type": "null" }, { "type": "undefined" }]
                        }]
                    ]
                }]
            ]
        });
        let decoded = decode_bidi_remote_value(&complex);
        assert_eq!(decoded["title"], "Gecko Page");
        assert_eq!(decoded["tags"], json!(["bidi", 153]));
        assert_eq!(decoded["scores"]["1"], json!(true));
        assert_eq!(decoded["scores"]["nested"], json!([null, null]));

        // Plain non-RemoteValue passes through untouched
        assert_eq!(decode_bidi_remote_value(&json!({"plain": 1})), json!({"plain": 1}));
    }

    #[test]
    fn parse_and_format_bidi_cookies_roundtrip() {
        let raw_bidi = json!({
            "name": "session_id",
            "value": { "type": "string", "value": "xyz=987" },
            "domain": ".example.test",
            "path": "/app",
            "httpOnly": true,
            "secure": true,
            "sameSite": "lax",
            "expiry": 1893456000
        });

        let cdp_cookie = parse_bidi_cookie(&raw_bidi).unwrap();
        assert_eq!(cdp_cookie["name"], "session_id");
        assert_eq!(cdp_cookie["value"], "xyz=987");
        assert_eq!(cdp_cookie["domain"], ".example.test");
        assert_eq!(cdp_cookie["path"], "/app");
        assert_eq!(cdp_cookie["httpOnly"], true);
        assert_eq!(cdp_cookie["secure"], true);
        assert_eq!(cdp_cookie["sameSite"], "Lax");
        assert_eq!(cdp_cookie["expires"], 1893456000.0);

        let partial = format_bidi_partial_cookie(&cdp_cookie).unwrap();
        assert_eq!(partial["name"], "session_id");
        assert_eq!(partial["value"]["type"], "string");
        assert_eq!(partial["value"]["value"], "xyz=987");
        assert_eq!(partial["domain"], ".example.test");
        assert_eq!(partial["path"], "/app");
        assert_eq!(partial["httpOnly"], true);
        assert_eq!(partial["secure"], true);
        assert_eq!(partial["sameSite"], "lax");
        assert_eq!(partial["expiry"].as_u64(), Some(1893456000));

        // Base64 BiDi cookie value decodes cleanly
        let b64_cookie = parse_bidi_cookie(&json!({
            "name": "bin_tok",
            "value": { "type": "base64", "value": "aGVsbG8=" },
            "domain": "example.test",
            "path": "/",
            "httpOnly": false,
            "secure": false,
            "sameSite": "default"
        }))
        .unwrap();
        assert_eq!(b64_cookie["value"], "hello");
        assert!(b64_cookie.get("expires").is_none());
        assert!(b64_cookie.get("sameSite").is_none());

        // Missing name -> None
        assert!(parse_bidi_cookie(&json!({ "name": "", "value": { "type": "string", "value": "x" } })).is_none());

        // format_bidi_partial_cookie derives domain from url when domain is absent
        let from_url = format_bidi_partial_cookie(&json!({
            "name": "pref",
            "value": "dark",
            "url": "https://sub.example.test:8443/dashboard"
        }))
        .unwrap();
        assert_eq!(from_url["domain"], "sub.example.test");
        assert_eq!(from_url["path"], "/");

        // Missing domain and url -> InvalidArg error
        assert!(format_bidi_partial_cookie(&json!({ "name": "orphan", "value": "1" })).is_err());
    }

    #[tokio::test]
    async fn bidi_session_mock_ws_full_control_and_extraction() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();

            let mut tabs: Vec<(String, String, String)> = vec![(
                "ctx-1".into(),
                "https://docs.example.test/start".into(),
                "Start Page".into(),
            )];
            let mut cookies: Vec<Value> = vec![json!({
                "name": "sid",
                "value": { "type": "string", "value": "initial-token" },
                "domain": "docs.example.test",
                "path": "/",
                "httpOnly": true,
                "secure": true,
                "sameSite": "lax",
                "expiry": 1893456000
            })];
            let mut local_storage: BTreeMap<String, String> = BTreeMap::new();
            local_storage.insert("theme".into(), "emerald".into());
            let mut session_storage: BTreeMap<String, String> = BTreeMap::new();
            let mut preload_count = 0usize;
            let mut next_ctx = 2usize;

            while let Some(Ok(msg)) = ws.next().await {
                let Message::Text(txt) = msg else { continue };
                let req: Value = serde_json::from_str(&txt).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap_or("");
                let params = &req["params"];

                let resp = match method {
                    "session.new" => {
                        // Also push an unsolicited BiDi event right after handshake
                        let ok = json!({
                            "type": "success",
                            "id": id,
                            "result": {
                                "sessionId": "bidi-sess-153",
                                "capabilities": {
                                    "browserName": "firefox",
                                    "browserVersion": "153.0",
                                    "platformName": "windows"
                                }
                            }
                        });
                        ws.send(Message::Text(ok.to_string().into())).await.unwrap();
                        let ev = json!({
                            "type": "event",
                            "method": "browsingContext.load",
                            "params": { "context": "ctx-1", "url": "https://docs.example.test/start" }
                        });
                        ws.send(Message::Text(ev.to_string().into())).await.unwrap();
                        continue;
                    }
                    "session.end" => json!({ "type": "success", "id": id, "result": {} }),
                    "browsingContext.getTree" => {
                        let ctxs: Vec<Value> = tabs
                            .iter()
                            .map(|(cid, url, _)| json!({ "context": cid, "url": url, "children": [] }))
                            .collect();
                        json!({ "type": "success", "id": id, "result": { "contexts": ctxs } })
                    }
                    "browsingContext.create" => {
                        let cid = format!("ctx-{next_ctx}");
                        next_ctx += 1;
                        tabs.push((cid.clone(), "about:blank".into(), String::new()));
                        json!({ "type": "success", "id": id, "result": { "context": cid } })
                    }
                    "browsingContext.navigate" => {
                        let cid = params["context"].as_str().unwrap_or("");
                        let url = params["url"].as_str().unwrap_or("");
                        assert_eq!(params["wait"].as_str(), Some("complete"));
                        if let Some(t) = tabs.iter_mut().find(|t| t.0 == cid) {
                            t.1 = url.to_string();
                            t.2 = format!("Title for {url}");
                        }
                        json!({ "type": "success", "id": id, "result": { "navigation": "nav-1", "url": url } })
                    }
                    "browsingContext.activate" => {
                        let cid = params["context"].as_str().unwrap_or("");
                        let ok = json!({ "type": "success", "id": id, "result": {} });
                        ws.send(Message::Text(ok.to_string().into())).await.unwrap();
                        let ev = json!({
                            "type": "event",
                            "method": "browsingContext.contextActivated",
                            "params": { "context": cid }
                        });
                        ws.send(Message::Text(ev.to_string().into())).await.unwrap();
                        continue;
                    }
                    "browsingContext.close" => {
                        let cid = params["context"].as_str().unwrap_or("");
                        tabs.retain(|t| t.0 != cid);
                        json!({ "type": "success", "id": id, "result": {} })
                    }
                    "browsingContext.captureScreenshot" => {
                        json!({ "type": "success", "id": id, "result": { "data": "iVBORw0KGgoAAAANSUhEUg==" } })
                    }
                    "browsingContext.handleUserPrompt" => {
                        assert_eq!(params["accept"], true);
                        assert_eq!(params["userText"], "confirmed-bidi");
                        json!({ "type": "success", "id": id, "result": {} })
                    }
                    "script.addPreloadScript" => {
                        let decl = params["functionDeclaration"].as_str().unwrap_or("");
                        assert!(decl.starts_with("() => {"));
                        assert!(decl.contains("__avkGeckoReady"));
                        preload_count += 1;
                        json!({
                            "type": "success",
                            "id": id,
                            "result": { "script": format!("preload-{preload_count}") }
                        })
                    }
                    "storage.getCookies" => {
                        json!({ "type": "success", "id": id, "result": { "cookies": cookies, "partitionKey": {} } })
                    }
                    "storage.setCookie" => {
                        let c = params["cookie"].clone();
                        assert_eq!(c["value"]["type"], "string");
                        cookies.retain(|ex| ex["name"] != c["name"] || ex["domain"] != c["domain"]);
                        cookies.push(c);
                        json!({ "type": "success", "id": id, "result": { "partitionKey": {} } })
                    }
                    "storage.deleteCookies" => {
                        let name = params["filter"]["name"].as_str().unwrap_or("");
                        let dom = params["filter"].get("domain").and_then(|v| v.as_str());
                        cookies.retain(|c| {
                            let same_name = c["name"].as_str() == Some(name);
                            let same_dom = dom.map(|d| c["domain"].as_str() == Some(d)).unwrap_or(true);
                            !(same_name && same_dom)
                        });
                        json!({ "type": "success", "id": id, "result": { "partitionKey": {} } })
                    }
                    "script.evaluate" => {
                        let cid = params["target"]["context"].as_str().unwrap_or("");
                        let expr = params["expression"].as_str().unwrap_or("");
                        if expr.contains("THROW_ERR") {
                            json!({
                                "type": "success",
                                "id": id,
                                "result": {
                                    "type": "exception",
                                    "realm": "r1",
                                    "exceptionDetails": {
                                        "text": "ReferenceError: THROW_ERR is not defined",
                                        "lineNumber": 0,
                                        "columnNumber": 0
                                    }
                                }
                            })
                        } else if expr.contains("document.title") && !expr.contains("ready_state") && !expr.contains("alternate_markdown_url") && !expr.contains("json_ld: jsonLd") && !expr.contains("scroll_x") {
                            let title = tabs
                                .iter()
                                .find(|t| t.0 == cid)
                                .map(|t| t.2.clone())
                                .unwrap_or_default();
                            json!({
                                "type": "success",
                                "id": id,
                                "result": { "type": "success", "realm": "r1", "result": encode_remote_value(&json!(title)) }
                            })
                        } else if expr.contains("ready_state") {
                            let (url, title) = tabs
                                .iter()
                                .find(|t| t.0 == cid)
                                .map(|t| (t.1.clone(), t.2.clone()))
                                .unwrap_or_default();
                            let state_val = json!({
                                "url": url,
                                "title": title,
                                "http_status": 200,
                                "ready_state": "complete"
                            });
                            json!({
                                "type": "success",
                                "id": id,
                                "result": { "type": "success", "realm": "r1", "result": encode_remote_value(&state_val) }
                            })
                        } else if expr.contains("localStorage.setItem(") {
                            local_storage.insert("injected".into(), "ok".into());
                            json!({
                                "type": "success",
                                "id": id,
                                "result": { "type": "success", "realm": "r1", "result": { "type": "undefined" } }
                            })
                        } else if expr.contains("sessionStorage.setItem(") {
                            session_storage.insert("tab_token".into(), "s-42".into());
                            json!({
                                "type": "success",
                                "id": id,
                                "result": { "type": "success", "realm": "r1", "result": { "type": "undefined" } }
                            })
                        } else if expr.contains("local_storage: ls") {
                            let st_val = json!({
                                "origin": "https://docs.example.test",
                                "local_storage": local_storage,
                                "session_storage": session_storage
                            });
                            json!({
                                "type": "success",
                                "id": id,
                                "result": { "type": "success", "realm": "r1", "result": encode_remote_value(&st_val) }
                            })
                        } else if expr.contains("alternate_markdown_url") {
                            let md_val = json!({
                                "url": "https://docs.example.test/start",
                                "title": "Start Page",
                                "strip_mode": "clutter",
                                "alternate_markdown_url": "https://docs.example.test/start.md",
                                "markdown": "# Gecko Guide\n\n".to_string() + &"观世音火狐提取内容。".repeat(60)
                            });
                            json!({
                                "type": "success",
                                "id": id,
                                "result": { "type": "success", "realm": "r1", "result": encode_remote_value(&md_val) }
                            })
                        } else if expr.contains("json_ld: jsonLd") {
                            let sd_val = json!({
                                "url": "https://docs.example.test/start",
                                "title": "Start Page",
                                "lang": "zh-CN",
                                "json_ld": [{ "@type": "WebPage", "name": "Gecko Guide" }],
                                "microdata": [],
                                "open_graph": { "og:title": "Gecko Guide" },
                                "twitter_card": { "twitter:card": "summary" },
                                "meta": { "description": "BiDi test" },
                                "links": { "canonical": "https://docs.example.test/start" },
                                "alternates": []
                            });
                            json!({
                                "type": "success",
                                "id": id,
                                "result": { "type": "success", "realm": "r1", "result": encode_remote_value(&sd_val) }
                            })
                        } else if expr == "1 + 41" {
                            json!({
                                "type": "success",
                                "id": id,
                                "result": { "type": "success", "realm": "r1", "result": { "type": "number", "value": 42 } }
                            })
                        } else {
                            json!({
                                "type": "success",
                                "id": id,
                                "result": { "type": "success", "realm": "r1", "result": { "type": "null" } }
                            })
                        }
                    }
                    _ => json!({
                        "type": "error",
                        "id": id,
                        "error": "unknown command",
                        "message": format!("unsupported method: {method}")
                    }),
                };
                ws.send(Message::Text(resp.to_string().into())).await.unwrap();
            }
        });

        let sess = BidiSession::connect(port).await.unwrap();
        assert_eq!(sess.info().port, port);
        assert_eq!(sess.info().session_id, "bidi-sess-153");
        assert_eq!(sess.info().browser_name, "firefox");
        assert_eq!(sess.info().browser_version, "153.0");

        // Subscribe before triggering an event-emitting command to verify live event streaming
        let mut rx = sess.subscribe();
        let def = sess.default_context().await.unwrap();
        assert_eq!(def, "ctx-1");

        let tabs = sess.list_tabs().await.unwrap();
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].id, "ctx-1");
        assert_eq!(tabs[0].title, "Start Page");

        // Open, activate (emitting a live BiDi event), and close a second tab
        let tab2 = sess.open_tab("https://docs.example.test/second").await.unwrap();
        assert_eq!(tab2.id, "ctx-2");
        assert_eq!(tab2.url, "https://docs.example.test/second");
        assert_eq!(tab2.title, "Title for https://docs.example.test/second");
        sess.activate_tab(&tab2.id).await.unwrap();
        let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev.method, "browsingContext.contextActivated");
        assert_eq!(ev.params["context"], "ctx-2");
        assert_eq!(sess.list_tabs().await.unwrap().len(), 2);
        sess.close_tab(&tab2.id).await.unwrap();
        assert_eq!(sess.list_tabs().await.unwrap().len(), 1);

        // Eval JS + exception handling
        assert_eq!(sess.eval_js("ctx-1", "1 + 41").await.unwrap(), json!(42));
        let js_err = sess.eval_js("ctx-1", "THROW_ERR()").await.unwrap_err();
        assert!(js_err.to_string().contains("ReferenceError: THROW_ERR"));

        // Preload script (even with trailing single-line comment)
        let script_id = sess
            .add_preload_script("window.__avkGeckoReady = true; // trailing comment")
            .await
            .unwrap();
        assert_eq!(script_id, "preload-1");

        // Cookies get / set / delete
        let initial_cookies = sess.get_all_cookies().await.unwrap();
        assert_eq!(initial_cookies.len(), 1);
        assert_eq!(initial_cookies[0]["name"], "sid");
        assert_eq!(initial_cookies[0]["value"], "initial-token");

        let applied = sess
            .set_cookies(&[
                json!({
                    "name": "mode",
                    "value": "bidi",
                    "domain": "docs.example.test",
                    "path": "/",
                    "sameSite": "Strict",
                    "expires": 1900000000.5
                }),
            ])
            .await
            .unwrap();
        assert_eq!(applied, 1);
        assert_eq!(sess.get_all_cookies().await.unwrap().len(), 2);

        sess.delete_cookies("mode", Some("docs.example.test")).await.unwrap();
        assert_eq!(sess.get_all_cookies().await.unwrap().len(), 1);

        // Screenshot & User Prompt
        let shot = sess.capture_screenshot("ctx-1").await.unwrap();
        assert_eq!(shot, "iVBORw0KGgoAAAANSUhEUg==");
        let prompt_res = sess
            .handle_user_prompt("ctx-1", true, Some("confirmed-bidi"))
            .await
            .unwrap();
        assert_eq!(prompt_res["ok"], true);

        // Storage get / set
        sess.set_storage_item("ctx-1", "local", "injected", "ok").await.unwrap();
        sess.set_storage_item("ctx-1", "session", "tab_token", "s-42").await.unwrap();
        let st = sess.get_storage("ctx-1").await.unwrap();
        assert_eq!(st.origin, "https://docs.example.test");
        assert_eq!(st.local_storage.get("theme").map(String::as_str), Some("emerald"));
        assert_eq!(st.local_storage.get("injected").map(String::as_str), Some("ok"));
        assert_eq!(st.session_storage.get("tab_token").map(String::as_str), Some("s-42"));

        // Page state, Markdown dump (with UTF-8 truncation), Structured Data
        let ps = sess.page_state("ctx-1").await.unwrap();
        assert_eq!(ps["http_status"], 200);
        assert_eq!(ps["ready_state"], "complete");

        let md = sess.dump_markdown("ctx-1", "clutter", None, 512).await.unwrap();
        assert_eq!(md.title, "Start Page");
        assert_eq!(md.source, "dom");
        assert!(md.truncated);
        assert!(md.byte_len <= 512);
        assert!(md.markdown.ends_with(MARKDOWN_TRUNCATED_SUFFIX));
        assert_eq!(
            md.alternate_markdown_url.as_deref(),
            Some("https://docs.example.test/start.md")
        );

        let sd = sess.extract_structured_data("ctx-1").await.unwrap();
        assert_eq!(sd.lang.as_deref(), Some("zh-CN"));
        assert_eq!(sd.json_ld.len(), 1);
        assert_eq!(sd.open_graph.get("og:title").unwrap(), "Gecko Guide");

        // Protocol error propagation
        let proto_err = sess.send("nonexistent.command", json!({})).await.unwrap_err();
        assert!(proto_err.to_string().contains("unknown command"));

        sess.end_session().await.unwrap();
        server_task.abort();
    }

    #[tokio::test]
    async fn bidi_session_semantic_state_freeze_and_restore_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let restored_log: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let restored_log_srv = restored_log.clone();

        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();

            let mut tabs: Vec<(String, String, String)> = vec![
                ("ctx-a".into(), "https://app.example.test/home".into(), "Home".into()),
                ("ctx-b".into(), "https://app.example.test/settings".into(), "Settings".into()),
            ];
            let mut cookies: Vec<Value> = vec![json!({
                "name": "auth",
                "value": { "type": "string", "value": "tok-1" },
                "domain": "app.example.test",
                "path": "/",
                "httpOnly": true,
                "secure": true,
                "sameSite": "lax",
                "expiry": 1950000000
            })];
            let mut next_id = 3usize;

            while let Some(Ok(msg)) = ws.next().await {
                let Message::Text(txt) = msg else { continue };
                let req: Value = serde_json::from_str(&txt).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap_or("");
                let params = &req["params"];

                let resp = match method {
                    "session.new" => json!({
                        "type": "success",
                        "id": id,
                        "result": {
                            "sessionId": "sem-1",
                            "capabilities": { "browserName": "firefox", "browserVersion": "153.0" }
                        }
                    }),
                    "browsingContext.getTree" => {
                        let ctxs: Vec<Value> = tabs
                            .iter()
                            .map(|(cid, url, _)| json!({ "context": cid, "url": url, "children": [] }))
                            .collect();
                        json!({ "type": "success", "id": id, "result": { "contexts": ctxs } })
                    }
                    "browsingContext.create" => {
                        let cid = format!("ctx-{next_id}");
                        next_id += 1;
                        tabs.push((cid.clone(), "about:blank".into(), String::new()));
                        restored_log_srv.lock().await.push(format!("create:{cid}"));
                        json!({ "type": "success", "id": id, "result": { "context": cid } })
                    }
                    "browsingContext.navigate" => {
                        let cid = params["context"].as_str().unwrap_or("");
                        let url = params["url"].as_str().unwrap_or("");
                        restored_log_srv.lock().await.push(format!("nav:{cid}:{url}"));
                        json!({ "type": "success", "id": id, "result": { "navigation": "n1", "url": url } })
                    }
                    "storage.getCookies" => {
                        json!({ "type": "success", "id": id, "result": { "cookies": cookies } })
                    }
                    "storage.setCookie" => {
                        let c = params["cookie"].clone();
                        restored_log_srv
                            .lock()
                            .await
                            .push(format!("cookie:{}", c["name"].as_str().unwrap_or("")));
                        cookies.push(c);
                        json!({ "type": "success", "id": id, "result": {} })
                    }
                    "script.evaluate" => {
                        let cid = params["target"]["context"].as_str().unwrap_or("");
                        let expr = params["expression"].as_str().unwrap_or("");
                        if expr.contains("scroll_x") {
                            let val = if cid == "ctx-a" {
                                json!({ "title": "Home", "scroll_x": 0.0, "scroll_y": 240.0 })
                            } else {
                                json!({ "title": "Settings", "scroll_x": 10.0, "scroll_y": 80.0 })
                            };
                            json!({
                                "type": "success",
                                "id": id,
                                "result": { "type": "success", "realm": "r1", "result": encode_remote_value(&val) }
                            })
                        } else if expr.contains("local_storage: ls") {
                            let val = json!({
                                "origin": "https://app.example.test",
                                "local_storage": { "lang": "zh-CN" },
                                "session_storage": { "draft": "hello" }
                            });
                            json!({
                                "type": "success",
                                "id": id,
                                "result": { "type": "success", "realm": "r1", "result": encode_remote_value(&val) }
                            })
                        } else if expr.starts_with("window.scrollTo(") {
                            restored_log_srv.lock().await.push(format!("scroll:{cid}:{expr}"));
                            json!({
                                "type": "success",
                                "id": id,
                                "result": { "type": "success", "realm": "r1", "result": { "type": "undefined" } }
                            })
                        } else if expr.contains(".setItem(") {
                            restored_log_srv.lock().await.push(format!("storage:{cid}:{expr}"));
                            json!({
                                "type": "success",
                                "id": id,
                                "result": { "type": "success", "realm": "r1", "result": { "type": "undefined" } }
                            })
                        } else {
                            json!({
                                "type": "success",
                                "id": id,
                                "result": { "type": "success", "realm": "r1", "result": encode_remote_value(&json!("")) }
                            })
                        }
                    }
                    _ => json!({ "type": "success", "id": id, "result": {} }),
                };
                ws.send(Message::Text(resp.to_string().into())).await.unwrap();
            }
        });

        let sess = BidiSession::connect(port).await.unwrap();
        let frozen = sess.capture_semantic_state().await.unwrap();
        assert!(frozen.captured_at.is_some());
        assert_eq!(frozen.tabs.len(), 2);
        assert_eq!(frozen.tabs[0].url, "https://app.example.test/home");
        assert_eq!(frozen.tabs[0].scroll_y, 240.0);
        assert_eq!(frozen.tabs[1].title, "Settings");
        assert_eq!(frozen.cookies.len(), 1);
        assert_eq!(frozen.cookies[0]["name"], "auth");
        // Deduplicated by origin across two same-origin tabs
        assert_eq!(frozen.storage.len(), 1);
        assert_eq!(frozen.storage[0].origin, "https://app.example.test");
        assert_eq!(
            frozen.storage[0].local_storage.get("lang").map(String::as_str),
            Some("zh-CN")
        );

        let report = sess.restore_semantic_state(&frozen).await.unwrap();
        assert_eq!(report["cookies_restored"], 1);
        assert_eq!(report["tabs_opened"], 2);
        assert_eq!(report["storage_origins_restored"], 2);

        let log = restored_log.lock().await.clone();
        assert!(log.iter().any(|s| s == "cookie:auth"));
        assert!(log.iter().any(|s| s == "nav:ctx-a:https://app.example.test/home"));
        assert!(log.iter().any(|s| s == "create:ctx-3"));
        assert!(log.iter().any(|s| s == "nav:ctx-3:https://app.example.test/settings"));
        assert!(log.iter().any(|s| s.contains("window.scrollTo(0, 240)")));
        assert!(log.iter().any(|s| s.contains("localStorage.setItem(\"lang\", \"zh-CN\")")));
        assert!(log.iter().any(|s| s.contains("sessionStorage.setItem(\"draft\", \"hello\")")));

        server_task.abort();
    }

    #[tokio::test]
    async fn wait_for_bidi_retries_until_server_ready_and_times_out_when_closed() {
        // Reserve an ephemeral port, drop listener, then start accepting after a brief delay.
        let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);

        let delayed_server = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(160)).await;
            let listener = TcpListener::bind(format!("127.0.0.1:{port}")).await.unwrap();
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                let Message::Text(txt) = msg else { continue };
                let req: Value = serde_json::from_str(&txt).unwrap();
                let id = req["id"].as_u64().unwrap();
                let resp = json!({
                    "type": "success",
                    "id": id,
                    "result": {
                        "sessionId": "retry-ok",
                        "capabilities": { "browserName": "firefox", "browserVersion": "153.0" }
                    }
                });
                ws.send(Message::Text(resp.to_string().into())).await.unwrap();
            }
        });

        let sess = wait_for_bidi(port, Duration::from_secs(3)).await.unwrap();
        assert_eq!(sess.info().session_id, "retry-ok");
        delayed_server.abort();

        // Now verify timeout on an unreachable port.
        let closed_probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_port = closed_probe.local_addr().unwrap().port();
        drop(closed_probe);

        let err = wait_for_bidi(closed_port, Duration::from_millis(250))
            .await
            .err()
            .expect("expected timeout on closed port");
        assert!(err.to_string().contains("timed out waiting for WebDriver BiDi"));
    }
}
