//! `avk-proxy` — Per-avatar Loopback Micro-Proxy (`127.0.0.1`, zero Win32).
//!
//! Provides:
//! 1. Per-avatar HTTP & HTTPS `CONNECT` forwarding with optional upstream HTTP/SOCKS5 proxy chain.
//! 2. Instant hot-reloadable Seclusion (闭关断网) — blocks external traffic while allowing loopback.
//! 3. Programmable request/response/UA/Cookie/cache/page replacement even when a taken-over
//!    client (e.g. Electron or another client with a stripped `--remote-debugging-port`).
//! 4. Live ring-buffer traffic inspection for Geek DevTools, CLI, and MCP.

pub mod fast_fetch;
pub mod ratelimit;

use avk_core::adblock::EasyListEngine;
use avk_core::error::{AvkError, Result};
use avk_core::model::RewriteRule;
use avk_core::pumen::wildcard_match;
use base64::Engine;
use chrono::{DateTime, Utc};
use ratelimit::HostRateLimiter;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::RwLock;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxyConfig {
    pub upstream_url: Option<String>,
    pub seclusion_offline: bool,
    pub rewrite_rules: Vec<RewriteRule>,
    /// Post-DNS SSRF guard blocking loopback/RFC1918/link-local/CGNAT/ULA/reserved IPs.
    #[serde(default)]
    pub block_private_networks: bool,
    /// Custom IPv4/IPv6 CIDR deny rules (e.g. `"10.0.0.0/8"`, `"192.168.1.0/24"`).
    #[serde(default)]
    pub blocked_cidrs: Vec<String>,
    /// Optional In-Page DevTools JS payload auto-injected into uncompressed plain HTTP `text/html` responses.
    #[serde(default)]
    pub inpage_devtools_js: Option<String>,
    /// Enable clean-room EasyList ad/tracker filtering in the per-avatar micro-proxy.
    #[serde(default)]
    pub easylist_enabled: bool,
    /// User-supplied EasyList / Adblock Plus filter lines (`||domain^`, `@@||allow^`, etc.).
    #[serde(default)]
    pub easylist_rules: Vec<String>,
    /// Per-host minimum spacing between requests in milliseconds (0 = disabled).
    #[serde(default)]
    pub host_rate_limit_ms: u64,
    /// Per-host token-bucket burst allowance when `host_rate_limit_ms > 0` (0 -> treated as 1).
    #[serde(default)]
    pub host_rate_limit_burst: u32,
}

/// Parsed IPv4 or IPv6 CIDR block for SSRF egress filtering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpCidr {
    V4 { network: u32, mask: u32, prefix: u8 },
    V6 { network: u128, mask: u128, prefix: u8 },
}

/// Parse an IPv4 or IPv6 CIDR specification (e.g. `"10.0.0.0/8"`, `"fc00::/7"`, or a bare IP).
pub fn parse_cidr(spec: &str) -> Option<IpCidr> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (addr_part, prefix_opt) = match trimmed.split_once('/') {
        Some((a, p)) => (a.trim(), Some(p.trim())),
        None => (trimmed, None),
    };
    let addr_clean = addr_part.trim_start_matches('[').trim_end_matches(']');
    match addr_clean.parse::<IpAddr>().ok()? {
        IpAddr::V4(v4) => {
            let prefix: u8 = match prefix_opt {
                Some(p) => p.parse().ok()?,
                None => 32,
            };
            if prefix > 32 {
                return None;
            }
            let mask = if prefix == 0 {
                0u32
            } else {
                u32::MAX << (32 - prefix as u32)
            };
            let network = u32::from(v4) & mask;
            Some(IpCidr::V4 {
                network,
                mask,
                prefix,
            })
        }
        IpAddr::V6(v6) => {
            let prefix: u8 = match prefix_opt {
                Some(p) => p.parse().ok()?,
                None => 128,
            };
            if prefix > 128 {
                return None;
            }
            let mask = if prefix == 0 {
                0u128
            } else {
                u128::MAX << (128 - prefix as u32)
            };
            let network = u128::from(v6) & mask;
            Some(IpCidr::V6 {
                network,
                mask,
                prefix,
            })
        }
    }
}

/// Test whether `ip` falls inside `cidr` (also unwrapping IPv4-mapped IPv6 `::ffff:x.x.x.x`
/// against IPv4 CIDRs to prevent dual-stack bypasses).
pub fn ip_in_cidr(ip: IpAddr, cidr: &IpCidr) -> bool {
    match (ip, *cidr) {
        (IpAddr::V4(v4), IpCidr::V4 { network, mask, .. }) => (u32::from(v4) & mask) == network,
        (IpAddr::V6(v6), IpCidr::V6 { network, mask, .. }) => (u128::from(v6) & mask) == network,
        (IpAddr::V6(v6), IpCidr::V4 { network, mask, .. }) => v6
            .to_ipv4_mapped()
            .map(|mapped| (u32::from(mapped) & mask) == network)
            .unwrap_or(false),
        _ => false,
    }
}

/// Return `true` when `ip` is loopback, RFC1918 private, link-local, CGNAT (`100.64.0.0/10`),
/// ULA (`fc00::/7`), unspecified (`0.0.0.0/8`, `::`), multicast, reserved/broadcast,
/// or an IPv4-mapped IPv6 address wrapping any of those ranges.
pub fn is_private_or_reserved_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_private_or_reserved_v4(v4),
        IpAddr::V6(v6) => is_private_or_reserved_v6(v6),
    }
}

fn is_private_or_reserved_v4(v4: Ipv4Addr) -> bool {
    let [a, b, _, _] = v4.octets();
    a == 127 // 127.0.0.0/8 loopback
        || a == 10 // 10.0.0.0/8 RFC1918
        || (a == 172 && (16..=31).contains(&b)) // 172.16.0.0/12 RFC1918
        || (a == 192 && b == 168) // 192.168.0.0/16 RFC1918
        || (a == 169 && b == 254) // 169.254.0.0/16 link-local / cloud IMDS
        || (a == 100 && (64..=127).contains(&b)) // 100.64.0.0/10 CGNAT (RFC 6598)
        || a == 0 // 0.0.0.0/8 unspecified / "this network"
        || v4.is_multicast() // 224.0.0.0/4
        || v4.is_broadcast() // 255.255.255.255
        || a >= 240 // 240.0.0.0/4 reserved
}

fn is_private_or_reserved_v6(v6: Ipv6Addr) -> bool {
    if v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() {
        return true;
    }
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return is_private_or_reserved_v4(mapped);
    }
    let seg0 = v6.segments()[0];
    // fc00::/7 Unique Local Address (ULA)
    if (seg0 & 0xfe00) == 0xfc00 {
        return true;
    }
    // fe80::/10 Link-Local Unicast
    if (seg0 & 0xffc0) == 0xfe80 {
        return true;
    }
    false
}

/// Inject `<script data-avk-devtools="1">...</script>` cleanly before `</body>`,
/// or `</html>`, or appended at the end of an uncompressed UTF-8 HTML document.
pub fn inject_devtools_into_html(html: &str, js: &str) -> String {
    if js.trim().is_empty() || html.contains("data-avk-devtools=\"1\"") {
        return html.to_string();
    }
    let safe_js = js.replace("</script", "<\\/script").replace("</SCRIPT", "<\\/SCRIPT");
    let tag = format!("<script data-avk-devtools=\"1\">{safe_js}</script>");

    // `to_ascii_lowercase()` strictly preserves UTF-8 byte offsets.
    let lower = html.to_ascii_lowercase();
    if let Some(pos) = lower.rfind("</body>") {
        let mut out = String::with_capacity(html.len() + tag.len());
        out.push_str(&html[..pos]);
        out.push_str(&tag);
        out.push_str(&html[pos..]);
        return out;
    }
    if let Some(pos) = lower.rfind("</html>") {
        let mut out = String::with_capacity(html.len() + tag.len());
        out.push_str(&html[..pos]);
        out.push_str(&tag);
        out.push_str(&html[pos..]);
        return out;
    }
    let mut out = String::with_capacity(html.len() + tag.len());
    out.push_str(html);
    out.push_str(&tag);
    out
}

#[derive(Debug, Clone, Default)]
struct ProxyExtras {
    host_overrides: BTreeMap<String, String>,
    blocked_hosts: Vec<String>,
    latency_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrafficEntry {
    pub timestamp: DateTime<Utc>,
    pub method: String,
    pub target: String,
    pub status: String,
    pub matched_rule: Option<String>,
}

#[derive(Clone)]
struct ProxyState {
    config: Arc<RwLock<ProxyConfig>>,
    extras: Arc<RwLock<ProxyExtras>>,
    traffic: Arc<RwLock<VecDeque<TrafficEntry>>>,
    easylist: Arc<RwLock<EasyListEngine>>,
    rate_limiter: Arc<HostRateLimiter>,
}

pub struct AvatarProxyHandle {
    pub port: u16,
    state: ProxyState,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
}

impl AvatarProxyHandle {
    pub async fn start(initial: ProxyConfig) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let initial_easylist = if initial.easylist_enabled {
            EasyListEngine::compile(&initial.easylist_rules, true)
        } else {
            EasyListEngine::default()
        };
        let rate_limiter = Arc::new(HostRateLimiter::new(
            initial.host_rate_limit_ms,
            initial.host_rate_limit_burst,
        ));
        let state = ProxyState {
            config: Arc::new(RwLock::new(initial)),
            extras: Arc::new(RwLock::new(ProxyExtras::default())),
            traffic: Arc::new(RwLock::new(VecDeque::with_capacity(200))),
            easylist: Arc::new(RwLock::new(initial_easylist)),
            rate_limiter,
        };
        let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);

        let loop_state = state.clone();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        if let Ok((stream, _)) = accepted {
                            let st = loop_state.clone();
                            tokio::spawn(async move {
                                let _ = handle_client(stream, st).await;
                            });
                        }
                    }
                }
            }
        });

        Ok(Self {
            port,
            state,
            shutdown_tx,
        })
    }

    pub async fn update_config(&self, next: ProxyConfig) {
        let next_easylist = if next.easylist_enabled {
            EasyListEngine::compile(&next.easylist_rules, true)
        } else {
            EasyListEngine::default()
        };
        let rl_ms = next.host_rate_limit_ms;
        let rl_burst = next.host_rate_limit_burst;
        *self.state.config.write().await = next;
        *self.state.easylist.write().await = next_easylist;
        self.state.rate_limiter.reconfigure(rl_ms, rl_burst).await;
    }

    pub async fn set_seclusion(&self, offline: bool) {
        self.state.config.write().await.seclusion_offline = offline;
    }

    pub async fn set_rules(&self, rules: Vec<RewriteRule>) {
        self.state.config.write().await.rewrite_rules = rules;
    }

    pub async fn set_host_overrides(&self, map: BTreeMap<String, String>) {
        self.state.extras.write().await.host_overrides = map;
    }

    pub async fn set_blocked_hosts(&self, hosts: Vec<String>) {
        self.state.extras.write().await.blocked_hosts = hosts;
    }

    pub async fn set_latency_ms(&self, latency_ms: u64) {
        self.state.extras.write().await.latency_ms = latency_ms;
    }

    pub async fn set_ssrf_guard(&self, block_private_networks: bool, blocked_cidrs: Vec<String>) {
        let mut cfg = self.state.config.write().await;
        cfg.block_private_networks = block_private_networks;
        cfg.blocked_cidrs = blocked_cidrs;
    }

    pub async fn set_inpage_devtools_js(&self, js: Option<String>) {
        self.state.config.write().await.inpage_devtools_js = js;
    }

    /// Hot-reload EasyList rules and enable/disable flag; returns compiled active rule count.
    pub async fn set_easylist(
        &self,
        enabled: bool,
        rules: Vec<String>,
        use_builtin_trackers: bool,
    ) -> usize {
        let engine = if enabled {
            EasyListEngine::compile(&rules, use_builtin_trackers)
        } else {
            EasyListEngine::default()
        };
        let count = engine.rule_count();
        {
            let mut cfg = self.state.config.write().await;
            cfg.easylist_enabled = enabled;
            cfg.easylist_rules = rules;
        }
        *self.state.easylist.write().await = engine;
        count
    }

    /// Hot-reload per-host token-bucket rate limiter settings (`host_rate_limit_ms == 0` disables).
    pub async fn set_rate_limit(&self, host_rate_limit_ms: u64, host_rate_limit_burst: u32) {
        {
            let mut cfg = self.state.config.write().await;
            cfg.host_rate_limit_ms = host_rate_limit_ms;
            cfg.host_rate_limit_burst = host_rate_limit_burst;
        }
        self.state
            .rate_limiter
            .reconfigure(host_rate_limit_ms, host_rate_limit_burst)
            .await;
    }

    pub async fn clear_traffic(&self) {
        self.state.traffic.write().await.clear();
    }

    pub async fn recent_traffic(&self, limit: usize) -> Vec<TrafficEntry> {
        let guard = self.state.traffic.read().await;
        guard.iter().rev().take(limit).cloned().collect()
    }

    pub fn stop(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

impl Drop for AvatarProxyHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn push_log(
    log: &Arc<RwLock<VecDeque<TrafficEntry>>>,
    method: &str,
    target: &str,
    status: &str,
    matched_rule: Option<String>,
) {
    let mut guard = log.write().await;
    if guard.len() >= 200 {
        guard.pop_front();
    }
    guard.push_back(TrafficEntry {
        timestamp: Utc::now(),
        method: method.to_string(),
        target: target.to_string(),
        status: status.to_string(),
        matched_rule,
    });
}

async fn handle_client(mut client: TcpStream, state: ProxyState) -> Result<()> {
    let log = &state.traffic;
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end;

    loop {
        let n = client.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_double_crlf(&buf) {
            header_end = pos;
            break;
        }
        if buf.len() > 128 * 1024 {
            return Err(AvkError::Runtime("HTTP header too large".into()));
        }
    }

    let head_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let body_tail = &buf[header_end + 4..];
    let mut lines = head_str.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 3 {
        return Ok(());
    }
    let method = parts[0];
    let target = parts[1];
    let version = parts[2];

    let cfg = state.config.read().await.clone();
    let ext = state.extras.read().await.clone();

    let is_connect = method.eq_ignore_ascii_case("CONNECT");
    let (req_host, req_port, req_host_port) = if is_connect {
        let (h, p) = split_host_port(target, 443);
        let hp = format!("{h}:{p}");
        (h, p, hp)
    } else if let Some((hp, _)) = parse_http_target(target, &head_str) {
        let (h, p) = split_host_port(&hp, 80);
        (h, p, hp)
    } else {
        (String::new(), 80, target.to_string())
    };

    let override_addr = if !req_host.is_empty() {
        resolve_host_override(&req_host, req_port, &ext.host_overrides)
    } else {
        None
    };

    // Check seclusion (闭关): block non-loopback targets immediately
    let is_loopback = target.contains("127.0.0.1")
        || target.contains("localhost")
        || is_loopback_host(&req_host)
        || override_addr
            .as_deref()
            .map(|a| is_loopback_host(&split_host_port(a, req_port).0))
            .unwrap_or(false);
    if cfg.seclusion_offline && !is_loopback {
        push_log(log, method, target, "503 SECLUDED", None).await;
        let resp = "HTTP/1.1 503 Service Unavailable\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\nContent-Length: 32\r\n\r\nAvalokite Seclusion Mode Active\n";
        let _ = client.write_all(resp.as_bytes()).await;
        return Ok(());
    }

    // Check host blocklist (applies to both HTTP and HTTPS CONNECT)
    if !req_host.is_empty() && is_host_blocked(&req_host, &req_host_port, &ext.blocked_hosts) {
        push_log(log, method, target, "403 BLOCKED", None).await;
        const BLOCKED_BODY: &str = "Avalokite Host Blocked\n";
        let resp = format!(
            "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
            BLOCKED_BODY.len(),
            BLOCKED_BODY
        );
        let _ = client.write_all(resp.as_bytes()).await;
        return Ok(());
    }

    // Check EasyList / Adblock Plus rules (applies to both HTTP and HTTPS CONNECT)
    if cfg.easylist_enabled {
        let decision = {
            let engine = state.easylist.read().await;
            if is_connect {
                engine.check_host(&req_host)
            } else {
                let full_url = build_http_check_url(target, &req_host, req_port);
                let referer_host = extract_referer_host(&head_str);
                let resource_type = extract_resource_type_hint(&head_str);
                engine.check(&full_url, referer_host.as_deref(), resource_type)
            }
        };
        if decision.blocked {
            write_easylist_block_response(
                &mut client,
                log,
                method,
                target,
                decision.matched_rule,
            )
            .await;
            return Ok(());
        }
    }

    // Apply simulated per-avatar latency before forwarding
    if ext.latency_ms > 0 {
        tokio::time::sleep(Duration::from_millis(ext.latency_ms.min(10_000))).await;
    }

    // Handle HTTPS CONNECT tunnel
    if is_connect {
        if override_addr.is_none() {
            if let Some(reason) = check_ssrf_guard(
                &req_host,
                req_port,
                cfg.block_private_networks,
                &cfg.blocked_cidrs,
            )
            .await
            {
                write_ssrf_block_response(&mut client, log, method, target, reason).await;
                return Ok(());
            }
        }
        if !req_host.is_empty() {
            state.rate_limiter.acquire(&req_host).await;
        }
        let (mut upstream, status_tag) = if let Some(ref remapped) = override_addr {
            let s = connect_target_maybe_override(remapped, cfg.upstream_url.as_deref(), true)
                .await?;
            (s, "200 TUNNEL (HOST_OVERRIDE)")
        } else {
            let s = connect_target(target, cfg.upstream_url.as_deref()).await?;
            (s, "200 TUNNEL")
        };
        push_log(log, "CONNECT", target, status_tag, None).await;
        client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await?;
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        return Ok(());
    }

    let devtools_js = cfg
        .inpage_devtools_js
        .as_deref()
        .filter(|s| !s.trim().is_empty());

    // Plain HTTP request: check programmable rewrite rules!
    let matched = cfg
        .rewrite_rules
        .iter()
        .find(|r| r.enabled && wildcard_match(&r.url_pattern, target));

    if let Some(rule) = matched {
        if let Some(replace_body) = &rule.replace_body {
            let status = rule.replace_status.unwrap_or(200);
            let ct = rule
                .replace_content_type
                .as_deref()
                .unwrap_or("text/html; charset=utf-8");
            let final_body_str = if let Some(js) = devtools_js {
                if ct.to_ascii_lowercase().contains("text/html") {
                    inject_devtools_into_html(replace_body, js)
                } else {
                    replace_body.clone()
                }
            } else {
                replace_body.clone()
            };
            let body_bytes = final_body_str.as_bytes();
            let mut resp_headers: Vec<(String, String)> = vec![
                ("Content-Type".into(), ct.into()),
                ("Content-Length".into(), body_bytes.len().to_string()),
                ("Connection".into(), "close".into()),
            ];
            if rule.disable_cache {
                resp_headers.push((
                    "Cache-Control".into(),
                    "no-store, no-cache, must-revalidate".into(),
                ));
            }
            for (k, v) in &rule.set_response_headers {
                resp_headers.retain(|(ek, _)| !ek.eq_ignore_ascii_case(k));
                resp_headers.push((k.clone(), v.clone()));
            }
            let mut resp = format!("HTTP/1.1 {status} OK\r\n");
            for (k, v) in &resp_headers {
                resp.push_str(&format!("{k}: {v}\r\n"));
            }
            resp.push_str("\r\n");
            push_log(
                log,
                method,
                target,
                &format!("{status} REPLACED"),
                Some(rule.name.clone()),
            )
            .await;
            client.write_all(resp.as_bytes()).await?;
            client.write_all(body_bytes).await?;
            return Ok(());
        }
    }

    // Parse host & origin path
    let (host_port, origin_path) = parse_http_target(target, &head_str)
        .ok_or_else(|| AvkError::Runtime(format!("invalid proxy target: {target}")))?;

    // Post-DNS SSRF Private-CIDR guard on plain HTTP (unless explicitly in host_overrides)
    if override_addr.is_none() {
        let (check_host, check_port) = split_host_port(&host_port, 80);
        if let Some(reason) = check_ssrf_guard(
            &check_host,
            check_port,
            cfg.block_private_networks,
            &cfg.blocked_cidrs,
        )
        .await
        {
            write_ssrf_block_response(&mut client, log, method, target, reason).await;
            return Ok(());
        }
    }

    // Per-host token-bucket rate limiter before dialing target
    let (rl_host, _) = split_host_port(&host_port, 80);
    if !rl_host.is_empty() {
        state.rate_limiter.acquire(&rl_host).await;
    }

    // Rebuild headers applying request header removals/rewrites (UA, Cookie, cache headers, etc.)
    // Note: original `Host:` header is intentionally preserved so virtual hosts work seamlessly
    // even when TCP connects to a remapped IP/port from `host_overrides`.
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_string();
            if key.eq_ignore_ascii_case("Proxy-Connection") {
                continue;
            }
            headers.push((key, v.trim().to_string()));
        }
    }
    if devtools_js.is_some() {
        headers.retain(|(k, _)| !k.eq_ignore_ascii_case("Accept-Encoding"));
    }
    if let Some(rule) = matched {
        for rem in &rule.remove_request_headers {
            headers.retain(|(k, _)| !k.eq_ignore_ascii_case(rem));
        }
        if rule.disable_cache {
            headers.retain(|(k, _)| {
                !k.eq_ignore_ascii_case("If-None-Match")
                    && !k.eq_ignore_ascii_case("If-Modified-Since")
            });
        }
        if rule
            .body_find
            .as_deref()
            .map(|s| !s.is_empty())
            .unwrap_or(false)
        {
            headers.retain(|(k, _)| !k.eq_ignore_ascii_case("Accept-Encoding"));
        }
        for (rk, rv) in &rule.set_request_headers {
            headers.retain(|(k, _)| !k.eq_ignore_ascii_case(rk));
            headers.push((rk.clone(), rv.clone()));
        }
    }
    headers.retain(|(k, _)| !k.eq_ignore_ascii_case("Connection"));
    headers.push(("Connection".into(), "close".into()));

    let is_host_override = override_addr.is_some();
    let connect_addr = override_addr.as_deref().unwrap_or(&host_port);
    let mut upstream =
        connect_target_maybe_override(connect_addr, cfg.upstream_url.as_deref(), is_host_override)
            .await?;

    let mut out_req = format!("{method} {origin_path} {version}\r\n");
    for (k, v) in &headers {
        out_req.push_str(&format!("{k}: {v}\r\n"));
    }
    out_req.push_str("\r\n");
    upstream.write_all(out_req.as_bytes()).await?;
    if !body_tail.is_empty() {
        upstream.write_all(body_tail).await?;
    }

    let tag_with_override = |base: &str| -> String {
        if is_host_override {
            format!("{base} (HOST_OVERRIDE)")
        } else {
            base.to_string()
        }
    };

    // If response header rewrite, disable_cache, partial body_find/body_replace, or in-page DevTools
    // injection is requested, buffer the plain HTTP response and rewrite headers + body cleanly.
    let needs_response_rewrite = matched.filter(|r| {
        !r.set_response_headers.is_empty()
            || r.disable_cache
            || r.body_find.as_deref().map(|s| !s.is_empty()).unwrap_or(false)
    });

    if needs_response_rewrite.is_some() || devtools_js.is_some() {
        let mut resp_buf = Vec::new();
        upstream.read_to_end(&mut resp_buf).await?;
        if let Some(pos) = find_double_crlf(&resp_buf) {
            let r_head = String::from_utf8_lossy(&resp_buf[..pos]).to_string();
            let raw_body = &resp_buf[pos + 4..];
            let mut r_lines = r_head.split("\r\n");
            let status_line = r_lines.next().unwrap_or("HTTP/1.1 200 OK");
            let mut r_headers: Vec<(String, String)> = Vec::new();
            let mut is_chunked = false;
            let mut content_type = String::new();
            let mut content_encoding = String::new();
            for l in r_lines {
                if let Some((k, v)) = l.split_once(':') {
                    let key = k.trim().to_string();
                    let val = v.trim().to_string();
                    if key.eq_ignore_ascii_case("Transfer-Encoding")
                        && val.to_ascii_lowercase().contains("chunked")
                    {
                        is_chunked = true;
                    } else if key.eq_ignore_ascii_case("Content-Type") {
                        content_type = val.clone();
                    } else if key.eq_ignore_ascii_case("Content-Encoding") {
                        content_encoding = val.clone();
                    }
                    r_headers.push((key, val));
                }
            }

            let mut final_body: Vec<u8> = raw_body.to_vec();
            let mut body_decoded = false;
            let mut body_modified = false;
            let mut devtools_injected = false;

            if let Some(rule) = needs_response_rewrite {
                if let Some(needle) = rule.body_find.as_deref().filter(|s| !s.is_empty()) {
                    let decoded = if is_chunked {
                        decode_chunked_bytes(raw_body)
                    } else {
                        raw_body.to_vec()
                    };
                    if let Ok(text) = String::from_utf8(decoded) {
                        let replacement = rule.body_replace.as_deref().unwrap_or("");
                        final_body = text.replace(needle, replacement).into_bytes();
                        body_decoded = true;
                        body_modified = true;
                    }
                }
            }

            if let Some(js) = devtools_js {
                let is_html = content_type.to_ascii_lowercase().contains("text/html");
                let enc_low = content_encoding.trim().to_ascii_lowercase();
                let is_uncompressed = enc_low.is_empty() || enc_low == "identity";
                if is_html && is_uncompressed {
                    let candidate = if is_chunked && !body_decoded {
                        decode_chunked_bytes(&final_body)
                    } else {
                        final_body.clone()
                    };
                    if let Ok(html) = String::from_utf8(candidate) {
                        let injected = inject_devtools_into_html(&html, js);
                        if injected != html {
                            final_body = injected.into_bytes();
                            body_modified = true;
                            devtools_injected = true;
                        }
                    }
                }
            }

            if body_modified {
                if is_chunked {
                    r_headers.retain(|(k, _)| !k.eq_ignore_ascii_case("Transfer-Encoding"));
                }
                r_headers.retain(|(k, _)| !k.eq_ignore_ascii_case("Content-Length"));
                r_headers.push(("Content-Length".into(), final_body.len().to_string()));
            }

            if devtools_injected {
                // Remove strict CSP headers that would block the user-enabled inline DevTools script.
                r_headers.retain(|(k, _)| {
                    !k.eq_ignore_ascii_case("Content-Security-Policy")
                        && !k.eq_ignore_ascii_case("Content-Security-Policy-Report-Only")
                });
            }

            if let Some(rule) = needs_response_rewrite {
                if rule.disable_cache {
                    r_headers.retain(|(k, _)| {
                        !k.eq_ignore_ascii_case("ETag")
                            && !k.eq_ignore_ascii_case("Cache-Control")
                            && !k.eq_ignore_ascii_case("Pragma")
                            && !k.eq_ignore_ascii_case("Expires")
                    });
                    r_headers.push((
                        "Cache-Control".into(),
                        "no-store, no-cache, must-revalidate".into(),
                    ));
                }

                for (rk, rv) in &rule.set_response_headers {
                    r_headers.retain(|(k, _)| !k.eq_ignore_ascii_case(rk));
                    r_headers.push((rk.clone(), rv.clone()));
                }
            }

            let mut rebuilt = format!("{status_line}\r\n");
            for (k, v) in &r_headers {
                rebuilt.push_str(&format!("{k}: {v}\r\n"));
            }
            rebuilt.push_str("\r\n");
            let base_tag = if devtools_injected && needs_response_rewrite.is_none() {
                "DEVTOOLS_INJECTED"
            } else if body_modified {
                "BODY_REWRITTEN"
            } else if needs_response_rewrite.is_some() {
                "REWRITTEN"
            } else {
                "FORWARDED"
            };
            let tag = tag_with_override(base_tag);
            push_log(
                log,
                method,
                target,
                &tag,
                needs_response_rewrite.map(|r| r.name.clone()),
            )
            .await;
            client.write_all(rebuilt.as_bytes()).await?;
            client.write_all(&final_body).await?;
            return Ok(());
        }
        let fwd_tag = tag_with_override("FORWARDED");
        push_log(
            log,
            method,
            target,
            &fwd_tag,
            matched.map(|r| r.name.clone()),
        )
        .await;
        client.write_all(&resp_buf).await?;
    } else {
        let fwd_tag = tag_with_override("FORWARDED");
        push_log(
            log,
            method,
            target,
            &fwd_tag,
            matched.map(|r| r.name.clone()),
        )
        .await;
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    }

    Ok(())
}

fn check_ip_blocked(
    ip: IpAddr,
    block_private_networks: bool,
    blocked_cidrs: &[IpCidr],
) -> Option<String> {
    if block_private_networks && is_private_or_reserved_ip(ip) {
        return Some(format!("ssrf-private-network:{ip}"));
    }
    if blocked_cidrs.iter().any(|c| ip_in_cidr(ip, c)) {
        return Some(format!("ssrf-blocked-cidr:{ip}"));
    }
    None
}

async fn check_ssrf_guard(
    host: &str,
    port: u16,
    block_private_networks: bool,
    blocked_cidrs: &[String],
) -> Option<String> {
    if !block_private_networks && blocked_cidrs.is_empty() {
        return None;
    }
    let parsed_cidrs: Vec<IpCidr> = blocked_cidrs.iter().filter_map(|s| parse_cidr(s)).collect();
    if !block_private_networks && parsed_cidrs.is_empty() {
        return None;
    }

    let bare = host.trim().trim_start_matches('[').trim_end_matches(']');
    if bare.is_empty() {
        return None;
    }

    if let Ok(ip) = bare.parse::<IpAddr>() {
        return check_ip_blocked(ip, block_private_networks, &parsed_cidrs);
    }

    if let Ok(addrs) = tokio::net::lookup_host((bare, port)).await {
        for addr in addrs {
            if let Some(reason) =
                check_ip_blocked(addr.ip(), block_private_networks, &parsed_cidrs)
            {
                return Some(reason);
            }
        }
    }
    None
}

async fn write_ssrf_block_response(
    client: &mut TcpStream,
    log: &Arc<RwLock<VecDeque<TrafficEntry>>>,
    method: &str,
    target: &str,
    reason: String,
) {
    push_log(log, method, target, "403 SSRF_BLOCKED", Some(reason)).await;
    const BODY: &str = "Avalokite SSRF Guard Blocked Private Network\n";
    let resp = format!(
        "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain; charset=utf-8\r\nX-Avalokite-Block: ssrf-private-network\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
        BODY.len(),
        BODY
    );
    let _ = client.write_all(resp.as_bytes()).await;
}

async fn write_easylist_block_response(
    client: &mut TcpStream,
    log: &Arc<RwLock<VecDeque<TrafficEntry>>>,
    method: &str,
    target: &str,
    matched_rule: Option<String>,
) {
    let safe_rule = matched_rule
        .unwrap_or_default()
        .replace(['\r', '\n'], "");
    push_log(
        log,
        method,
        target,
        "403 EASYLIST_BLOCKED",
        if safe_rule.is_empty() {
            None
        } else {
            Some(safe_rule.clone())
        },
    )
    .await;
    const BODY: &str = "Avalokite EasyList Blocked\n";
    let resp = format!(
        "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain; charset=utf-8\r\nX-Avalokite-Block: easylist\r\nX-Avalokite-Rule: {safe_rule}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
        BODY.len(),
        BODY
    );
    let _ = client.write_all(resp.as_bytes()).await;
}

fn build_http_check_url(target: &str, req_host: &str, req_port: u16) -> String {
    if target.starts_with("http://") || target.starts_with("https://") {
        return target.to_string();
    }
    let path = if target.starts_with('/') {
        target.to_string()
    } else {
        format!("/{target}")
    };
    if req_port == 80 {
        format!("http://{req_host}{path}")
    } else {
        format!("http://{req_host}:{req_port}{path}")
    }
}

fn extract_header_value<'a>(head_str: &'a str, name: &str) -> Option<&'a str> {
    for line in head_str.split("\r\n").skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case(name) {
                let val = v.trim();
                if !val.is_empty() {
                    return Some(val);
                }
            }
        }
    }
    None
}

fn extract_referer_host(head_str: &str) -> Option<String> {
    let referer = extract_header_value(head_str, "Referer")?;
    let parsed = url::Url::parse(referer).ok()?;
    parsed.host_str().map(|h| h.to_ascii_lowercase())
}

fn extract_resource_type_hint(head_str: &str) -> Option<&'static str> {
    let dest = extract_header_value(head_str, "Sec-Fetch-Dest")?;
    match dest.to_ascii_lowercase().as_str() {
        "script" | "worker" | "sharedworker" | "serviceworker" => Some("script"),
        "image" => Some("image"),
        "style" => Some("stylesheet"),
        "font" => Some("font"),
        "audio" | "video" | "track" => Some("media"),
        "iframe" | "frame" => Some("subdocument"),
        "document" => Some("document"),
        "object" | "embed" => Some("object"),
        _ => None,
    }
}

fn split_host_port(host_port: &str, default_port: u16) -> (String, u16) {
    let trimmed = host_port.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((host, after)) = rest.split_once(']') {
            let port = after
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(default_port);
            return (format!("[{host}]"), port);
        }
    }
    if let Some((h, p_str)) = trimmed.rsplit_once(':') {
        if !h.contains(':') {
            if let Ok(port) = p_str.parse::<u16>() {
                return (h.to_string(), port);
            }
        }
    }
    (trimmed.to_string(), default_port)
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.trim();
    h.eq_ignore_ascii_case("localhost")
        || h == "127.0.0.1"
        || h == "::1"
        || h == "[::1]"
        || h.starts_with("127.")
}

fn is_host_blocked(host: &str, host_port: &str, blocked_hosts: &[String]) -> bool {
    blocked_hosts.iter().any(|raw| {
        let pat = raw.trim();
        !pat.is_empty() && (wildcard_match(pat, host) || wildcard_match(pat, host_port))
    })
}

fn resolve_host_override(
    host: &str,
    default_port: u16,
    overrides: &BTreeMap<String, String>,
) -> Option<String> {
    if overrides.is_empty() {
        return None;
    }
    // 1. Exact case-insensitive match takes precedence over wildcards.
    let mapped = overrides
        .iter()
        .find(|(k, _)| k.trim().eq_ignore_ascii_case(host))
        .or_else(|| {
            overrides
                .iter()
                .find(|(k, _)| !k.trim().is_empty() && wildcard_match(k.trim(), host))
        })
        .map(|(_, v)| v.trim())?;

    if mapped.is_empty() {
        return None;
    }

    if mapped.starts_with('[') {
        if mapped.contains("]:") {
            return Some(mapped.to_string());
        }
        return Some(format!("{mapped}:{default_port}"));
    }
    if let Some((h, p_str)) = mapped.rsplit_once(':') {
        if !h.contains(':') && p_str.parse::<u16>().is_ok() {
            return Some(mapped.to_string());
        }
    }
    if mapped.contains(':') {
        return Some(format!("[{mapped}]:{default_port}"));
    }
    Some(format!("{mapped}:{default_port}"))
}

async fn connect_target_maybe_override(
    target_host_port: &str,
    upstream_url: Option<&str>,
    is_override: bool,
) -> Result<TcpStream> {
    if is_override {
        let (h, _) = split_host_port(target_host_port, 80);
        if is_loopback_host(&h) {
            return Ok(TcpStream::connect(target_host_port).await?);
        }
    }
    connect_target(target_host_port, upstream_url).await
}

async fn connect_target(target_host_port: &str, upstream_url: Option<&str>) -> Result<TcpStream> {
    let Some(up) = upstream_url.filter(|s| !s.trim().is_empty()) else {
        return Ok(TcpStream::connect(target_host_port).await?);
    };

    let (scheme, rest) = up.split_once("://").unwrap_or(("http", up));
    let (auth, host_port) = match rest.rsplit_once('@') {
        Some((a, hp)) => (Some(a), hp.split('/').next().unwrap_or(hp)),
        None => (None, rest.split('/').next().unwrap_or(rest)),
    };

    if scheme.to_lowercase().starts_with("socks5") {
        connect_via_socks5(host_port, auth, target_host_port).await
    } else {
        connect_via_http_proxy(host_port, auth, target_host_port).await
    }
}

async fn connect_via_http_proxy(
    proxy_addr: &str,
    auth: Option<&str>,
    target: &str,
) -> Result<TcpStream> {
    let mut s = TcpStream::connect(proxy_addr).await?;
    let mut req = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if let Some(a) = auth {
        let b64 = base64::engine::general_purpose::STANDARD.encode(a.as_bytes());
        req.push_str(&format!("Proxy-Authorization: Basic {b64}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).await?;
    let mut resp = [0u8; 1024];
    let n = s.read(&mut resp).await?;
    let line = String::from_utf8_lossy(&resp[..n]);
    if !line.contains(" 200 ") {
        return Err(AvkError::Runtime(format!(
            "upstream HTTP proxy rejected CONNECT: {}",
            line.lines().next().unwrap_or("")
        )));
    }
    Ok(s)
}

async fn connect_via_socks5(
    proxy_addr: &str,
    auth: Option<&str>,
    target: &str,
) -> Result<TcpStream> {
    let mut s = TcpStream::connect(proxy_addr).await?;
    if auth.is_some() {
        s.write_all(&[0x05, 0x02, 0x00, 0x02]).await?;
    } else {
        s.write_all(&[0x05, 0x01, 0x00]).await?;
    }
    let mut greeting = [0u8; 2];
    s.read_exact(&mut greeting).await?;
    if greeting[0] != 0x05 {
        return Err(AvkError::Runtime("invalid SOCKS5 server response".into()));
    }
    if greeting[1] == 0x02 {
        let (u, p) = auth.and_then(|a| a.split_once(':')).unwrap_or(("", ""));
        let mut msg = vec![0x01, u.len() as u8];
        msg.extend_from_slice(u.as_bytes());
        msg.push(p.len() as u8);
        msg.extend_from_slice(p.as_bytes());
        s.write_all(&msg).await?;
        let mut auth_resp = [0u8; 2];
        s.read_exact(&mut auth_resp).await?;
        if auth_resp[1] != 0x00 {
            return Err(AvkError::Runtime("SOCKS5 authentication failed".into()));
        }
    }

    let (host, port_s) = target
        .rsplit_once(':')
        .ok_or_else(|| AvkError::InvalidArg(format!("target missing port: {target}")))?;
    let port: u16 = port_s
        .parse()
        .map_err(|_| AvkError::InvalidArg(format!("invalid port: {port_s}")))?;

    let mut req = vec![0x05, 0x01, 0x00, 0x03, host.len() as u8];
    req.extend_from_slice(host.as_bytes());
    req.extend_from_slice(&port.to_be_bytes());
    s.write_all(&req).await?;

    let mut head = [0u8; 4];
    s.read_exact(&mut head).await?;
    if head[1] != 0x00 {
        return Err(AvkError::Runtime(format!(
            "SOCKS5 connect failed code {}",
            head[1]
        )));
    }
    match head[3] {
        0x01 => {
            let mut skip = [0u8; 6];
            s.read_exact(&mut skip).await?;
        }
        0x03 => {
            let mut len = [0u8; 1];
            s.read_exact(&mut len).await?;
            let mut skip = vec![0u8; len[0] as usize + 2];
            s.read_exact(&mut skip).await?;
        }
        0x04 => {
            let mut skip = [0u8; 18];
            s.read_exact(&mut skip).await?;
        }
        _ => {}
    }
    Ok(s)
}

fn find_double_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn decode_chunked_bytes(mut input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(pos) = input.windows(2).position(|w| w == b"\r\n") {
        let len_line = String::from_utf8_lossy(&input[..pos]);
        let hex = len_line.split(';').next().unwrap_or("").trim();
        let len = usize::from_str_radix(hex, 16).unwrap_or(0);
        let rest = &input[pos + 2..];
        if len == 0 || rest.len() < len {
            break;
        }
        out.extend_from_slice(&rest[..len]);
        input = &rest[len..];
        if input.starts_with(b"\r\n") {
            input = &input[2..];
        }
    }
    out
}

fn parse_http_target(target: &str, headers: &str) -> Option<(String, String)> {
    let normalize_hp = |hp: &str| -> String {
        if hp.starts_with('[') {
            if hp.contains("]:") {
                hp.to_string()
            } else {
                format!("{hp}:80")
            }
        } else if hp.contains(':') {
            hp.to_string()
        } else {
            format!("{hp}:80")
        }
    };
    if let Some(rest) = target.strip_prefix("http://") {
        let (hp, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        return Some((normalize_hp(hp), path.to_string()));
    }
    for line in headers.split("\r\n").skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("Host") {
                let hp = v.trim();
                return Some((normalize_hp(hp), target.to_string()));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[tokio::test]
    async fn proxy_rewrites_ua_replaces_page_and_blocks_seclusion() {
        // Start tiny loopback echo HTTP server
        let echo_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_port = echo_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = echo_listener.accept().await {
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    req.len(),
                    req
                );
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        let mut ua_rule = RewriteRule::default();
        ua_rule.name = "Mobile UA".into();
        ua_rule.url_pattern = format!("*127.0.0.1:{echo_port}/echo*");
        ua_rule
            .set_request_headers
            .insert("User-Agent".into(), "TestAgent/7.5".into());

        let mut page_rule = RewriteRule::default();
        page_rule.name = "Replace Page".into();
        page_rule.url_pattern = "*replace.invalid/test*".into();
        page_rule.replace_status = Some(200);
        page_rule.replace_body = Some("<h1>REPLACED_BY_AVALOKITE</h1>".into());
        page_rule.set_response_headers = BTreeMap::from([("X-Avk".into(), "yes".into())]);

        let proxy = AvatarProxyHandle::start(ProxyConfig {
            upstream_url: None,
            seclusion_offline: false,
            rewrite_rules: vec![ua_rule, page_rule],
            ..Default::default()
        })
        .await
        .unwrap();

        // 1. UA rewrite against loopback echo server
        let mut c1 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        let req1 = format!(
            "GET http://127.0.0.1:{echo_port}/echo HTTP/1.1\r\nHost: 127.0.0.1:{echo_port}\r\nUser-Agent: DesktopOrig\r\n\r\n"
        );
        c1.write_all(req1.as_bytes()).await.unwrap();
        let mut out1 = String::new();
        c1.read_to_string(&mut out1).await.unwrap();
        assert!(out1.contains("User-Agent: TestAgent/7.5"));

        // 2. Full page replacement without touching external network
        let mut c2 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        c2.write_all(
            b"GET http://replace.invalid/test HTTP/1.1\r\nHost: replace.invalid\r\n\r\n",
        )
        .await
        .unwrap();
        let mut out2 = String::new();
        c2.read_to_string(&mut out2).await.unwrap();
        assert!(out2.contains("REPLACED_BY_AVALOKITE"));
        assert!(out2.contains("X-Avk: yes"));

        // 3. Hot-toggle seclusion mode -> external blocked with 503
        proxy.set_seclusion(true).await;
        let mut c3 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        c3.write_all(b"GET http://example.com/ HTTP/1.1\r\nHost: example.com\r\n\r\n")
            .await
            .unwrap();
        let mut out3 = String::new();
        c3.read_to_string(&mut out3).await.unwrap();
        assert!(out3.contains("503 Service Unavailable"));
        assert!(proxy.recent_traffic(10).await.len() >= 3);
    }

    #[tokio::test]
    async fn proxy_removes_headers_disables_cache_and_replaces_partial_body() {
        let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = upstream_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = upstream_listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let body = if req.starts_with("GET /page ") {
                    "<html><body><h1>Hello WORLD</h1></body></html>".to_string()
                } else {
                    req
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nETag: \"v123\"\r\nCache-Control: max-age=3600\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        let mut strip_and_cache_rule = RewriteRule::default();
        strip_and_cache_rule.name = "Strip Headers + Disable Cache".into();
        strip_and_cache_rule.url_pattern = format!("*127.0.0.1:{up_port}/echo*");
        strip_and_cache_rule.remove_request_headers = vec!["X-Secret-Tracker".into()];
        strip_and_cache_rule.disable_cache = true;

        let mut partial_body_rule = RewriteRule::default();
        partial_body_rule.name = "Partial Body Replace".into();
        partial_body_rule.url_pattern = format!("*127.0.0.1:{up_port}/page*");
        partial_body_rule.body_find = Some("WORLD".into());
        partial_body_rule.body_replace = Some("AVALOKITE_HYPERVISOR".into());
        partial_body_rule.disable_cache = true;

        let proxy = AvatarProxyHandle::start(ProxyConfig {
            upstream_url: None,
            seclusion_offline: false,
            rewrite_rules: vec![strip_and_cache_rule, partial_body_rule],
            ..Default::default()
        })
        .await
        .unwrap();

        // 1. Verify remove_request_headers + disable_cache (strips If-None-Match & ETag, adds no-store)
        let mut c1 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        let req1 = format!(
            "GET http://127.0.0.1:{up_port}/echo HTTP/1.1\r\nHost: 127.0.0.1:{up_port}\r\nX-Secret-Tracker: drop-me\r\nX-Keep: ok\r\nIf-None-Match: \"v123\"\r\n\r\n"
        );
        c1.write_all(req1.as_bytes()).await.unwrap();
        let mut out1 = String::new();
        c1.read_to_string(&mut out1).await.unwrap();
        let (head1, body1) = out1.split_once("\r\n\r\n").unwrap();
        assert!(!body1.contains("X-Secret-Tracker"));
        assert!(!body1.contains("If-None-Match"));
        assert!(body1.contains("X-Keep: ok"));
        assert!(!head1.contains("ETag:"));
        assert!(head1.contains("Cache-Control: no-store, no-cache, must-revalidate"));

        // 2. Verify partial body_find / body_replace updates body AND exact Content-Length
        let mut c2 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        let req2 = format!(
            "GET http://127.0.0.1:{up_port}/page HTTP/1.1\r\nHost: 127.0.0.1:{up_port}\r\nAccept-Encoding: gzip\r\n\r\n"
        );
        c2.write_all(req2.as_bytes()).await.unwrap();
        let mut out2 = String::new();
        c2.read_to_string(&mut out2).await.unwrap();
        let (head2, body2) = out2.split_once("\r\n\r\n").unwrap();
        let expected_body = "<html><body><h1>Hello AVALOKITE_HYPERVISOR</h1></body></html>";
        assert_eq!(body2, expected_body);
        assert!(head2.contains(&format!("Content-Length: {}", expected_body.len())));
        assert!(head2.contains("Cache-Control: no-store, no-cache, must-revalidate"));
        assert!(!head2.contains("ETag:"));
    }

    #[tokio::test]
    async fn proxy_virtual_hosts_remaps_http_and_https_connect() {
        // 1. Mock HTTP server echoing raw request (so we can verify preserved Host header)
        let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_port = http_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = http_listener.accept().await {
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    req.len(),
                    req
                );
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        // 2. Mock raw TCP echo server for HTTPS CONNECT tunnel remapping
        let tunnel_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tunnel_port = tunnel_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = tunnel_listener.accept().await {
                let mut buf = [0u8; 256];
                if let Ok(n) = s.read(&mut buf).await {
                    if n > 0 {
                        let mut reply = b"ECHO:".to_vec();
                        reply.extend_from_slice(&buf[..n]);
                        let _ = s.write_all(&reply).await;
                    }
                }
            }
        });

        let proxy = AvatarProxyHandle::start(ProxyConfig {
            upstream_url: None,
            seclusion_offline: false,
            rewrite_rules: vec![],
            ..Default::default()
        })
        .await
        .unwrap();

        // Map virtual.avk.test -> http_port for HTTP test, and wildcard *.tunnel.test -> tunnel_port
        let mut overrides = BTreeMap::new();
        overrides.insert("virtual.avk.test".into(), format!("127.0.0.1:{http_port}"));
        overrides.insert("*.portkeep.test".into(), "127.0.0.1".into());
        proxy.set_host_overrides(overrides).await;

        // A. Plain HTTP GET http://virtual.avk.test/hello -> connects to http_port, preserves Host header!
        let mut c1 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        c1.write_all(
            b"GET http://virtual.avk.test/hello HTTP/1.1\r\nHost: virtual.avk.test\r\n\r\n",
        )
        .await
        .unwrap();
        let mut out1 = String::new();
        c1.read_to_string(&mut out1).await.unwrap();
        assert!(out1.contains("GET /hello HTTP/1.1"));
        assert!(out1.contains("Host: virtual.avk.test"));

        // B. Port-preserving IP-only override: http://api.portkeep.test:{http_port}/ping -> 127.0.0.1:{http_port}
        let mut c_keep = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        let req_keep = format!(
            "GET http://api.portkeep.test:{http_port}/ping HTTP/1.1\r\nHost: api.portkeep.test:{http_port}\r\n\r\n"
        );
        c_keep.write_all(req_keep.as_bytes()).await.unwrap();
        let mut out_keep = String::new();
        c_keep.read_to_string(&mut out_keep).await.unwrap();
        assert!(out_keep.contains("GET /ping HTTP/1.1"));
        assert!(out_keep.contains(&format!("Host: api.portkeep.test:{http_port}")));

        // C. HTTPS CONNECT virtual.avk.test:443 -> remapped to tunnel_port echo server
        let mut connect_map = BTreeMap::new();
        connect_map.insert("virtual.avk.test".into(), format!("127.0.0.1:{tunnel_port}"));
        proxy.set_host_overrides(connect_map).await;

        let mut c2 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        c2.write_all(b"CONNECT virtual.avk.test:443 HTTP/1.1\r\nHost: virtual.avk.test:443\r\n\r\n")
            .await
            .unwrap();
        let mut hdr_buf = [0u8; 128];
        let n = c2.read(&mut hdr_buf).await.unwrap();
        let hdr = String::from_utf8_lossy(&hdr_buf[..n]);
        assert!(hdr.starts_with("HTTP/1.1 200 Connection Established"));

        c2.write_all(b"PING_TLS_PAYLOAD").await.unwrap();
        let mut echo_buf = [0u8; 128];
        let en = c2.read(&mut echo_buf).await.unwrap();
        assert_eq!(&echo_buf[..en], b"ECHO:PING_TLS_PAYLOAD");

        let logs = proxy.recent_traffic(10).await;
        assert!(logs.iter().any(|e| e.status == "200 TUNNEL (HOST_OVERRIDE)"));
        assert!(logs.iter().any(|e| e.status == "FORWARDED (HOST_OVERRIDE)"));
    }

    #[tokio::test]
    async fn proxy_blocked_hosts_latency_and_clear_traffic() {
        let echo_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_port = echo_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = echo_listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK";
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        let proxy = AvatarProxyHandle::start(ProxyConfig {
            upstream_url: None,
            seclusion_offline: false,
            rewrite_rules: vec![],
            ..Default::default()
        })
        .await
        .unwrap();

        proxy
            .set_blocked_hosts(vec!["*.ads.invalid".into(), "blocked.test".into()])
            .await;

        // 1. Plain HTTP blocked host -> 403 Forbidden
        let mut c1 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        c1.write_all(b"GET http://track.ads.invalid/pixel HTTP/1.1\r\nHost: track.ads.invalid\r\n\r\n")
            .await
            .unwrap();
        let mut out1 = String::new();
        c1.read_to_string(&mut out1).await.unwrap();
        assert!(out1.contains("403 Forbidden"));
        assert!(out1.contains("Avalokite Host Blocked"));

        // 2. HTTPS CONNECT blocked host -> 403 Forbidden
        let mut c2 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        c2.write_all(b"CONNECT blocked.test:443 HTTP/1.1\r\nHost: blocked.test:443\r\n\r\n")
            .await
            .unwrap();
        let mut out2 = String::new();
        c2.read_to_string(&mut out2).await.unwrap();
        assert!(out2.contains("403 Forbidden"));
        assert!(out2.contains("Avalokite Host Blocked"));

        let logs = proxy.recent_traffic(10).await;
        assert_eq!(logs.iter().filter(|e| e.status == "403 BLOCKED").count(), 2);

        // 3. Simulated latency_ms delay on forwarded request
        proxy.set_latency_ms(120).await;
        let t0 = tokio::time::Instant::now();
        let mut c3 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        let req3 = format!(
            "GET http://127.0.0.1:{echo_port}/slow HTTP/1.1\r\nHost: 127.0.0.1:{echo_port}\r\n\r\n"
        );
        c3.write_all(req3.as_bytes()).await.unwrap();
        let mut out3 = String::new();
        c3.read_to_string(&mut out3).await.unwrap();
        assert!(out3.ends_with("OK"));
        assert!(
            t0.elapsed() >= Duration::from_millis(100),
            "expected simulated latency >= 100ms, got {:?}",
            t0.elapsed()
        );

        // 4. clear_traffic() empties the ring buffer
        assert!(!proxy.recent_traffic(10).await.is_empty());
        proxy.clear_traffic().await;
        assert!(proxy.recent_traffic(10).await.is_empty());
    }

    #[test]
    fn ssrf_cidr_and_private_ip_detection_covers_ipv4_ipv6_and_mapped() {
        // Private / reserved IPv4 ranges
        for priv_ip in [
            "127.0.0.1",
            "127.255.255.254",
            "10.0.0.1",
            "10.255.255.255",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.0.1",
            "192.168.100.25",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.254",
            "0.0.0.0",
            "0.1.2.3",
            "224.0.0.1",
            "255.255.255.255",
        ] {
            let ip: IpAddr = priv_ip.parse().unwrap();
            assert!(
                is_private_or_reserved_ip(ip),
                "expected private/reserved for IPv4 {priv_ip}"
            );
        }

        // Public IPv4
        for pub_ip in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "172.15.255.255",
            "172.32.0.1",
            "100.63.255.255",
            "100.128.0.1",
        ] {
            let ip: IpAddr = pub_ip.parse().unwrap();
            assert!(
                !is_private_or_reserved_ip(ip),
                "expected public for IPv4 {pub_ip}"
            );
        }

        // Private / reserved IPv6 + IPv4-mapped IPv6
        for priv_v6 in [
            "::1",
            "::",
            "fc00::1",
            "fd12:3456:789a::1",
            "fe80::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.5",
            "::ffff:169.254.169.254",
            "::ffff:192.168.1.10",
            "::ffff:100.64.0.1",
        ] {
            let ip: IpAddr = priv_v6.parse().unwrap();
            assert!(
                is_private_or_reserved_ip(ip),
                "expected private/reserved for IPv6 {priv_v6}"
            );
        }

        // Public IPv6 + IPv4-mapped public IPv6
        for pub_v6 in [
            "2606:2800:220:1:248:1893:25c8:1946",
            "2001:4860:4860::8888",
            "::ffff:1.1.1.1",
        ] {
            let ip: IpAddr = pub_v6.parse().unwrap();
            assert!(
                !is_private_or_reserved_ip(ip),
                "expected public for IPv6 {pub_v6}"
            );
        }

        // CIDR parsing & matching (including IPv4-mapped IPv6 against IPv4 CIDR)
        let c4 = parse_cidr("203.0.113.0/24").unwrap();
        assert!(ip_in_cidr("203.0.113.42".parse().unwrap(), &c4));
        assert!(ip_in_cidr("::ffff:203.0.113.42".parse().unwrap(), &c4));
        assert!(!ip_in_cidr("203.0.114.1".parse().unwrap(), &c4));

        let c6 = parse_cidr("2001:db8::/32").unwrap();
        assert!(ip_in_cidr("2001:db8:abcd::1".parse().unwrap(), &c6));
        assert!(!ip_in_cidr("2001:db9::1".parse().unwrap(), &c6));

        assert!(parse_cidr("10.0.0.0/33").is_none());
        assert!(parse_cidr("fc00::/129").is_none());
        assert!(parse_cidr("not-a-cidr").is_none());
    }

    #[tokio::test]
    async fn proxy_ssrf_guard_blocks_http_and_connect_and_allows_explicit_host_override() {
        let local_srv = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local_port = local_srv.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = local_srv.accept().await {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 7\r\nConnection: close\r\n\r\nALLOWED";
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        let proxy = AvatarProxyHandle::start(ProxyConfig {
            block_private_networks: true,
            blocked_cidrs: vec!["203.0.113.0/24".into()],
            ..Default::default()
        })
        .await
        .unwrap();

        // 1. Plain HTTP to 127.0.0.1 -> blocked with 403 + X-Avalokite-Block: ssrf-private-network
        let mut c1 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        let req1 = format!(
            "GET http://127.0.0.1:{local_port}/secret HTTP/1.1\r\nHost: 127.0.0.1:{local_port}\r\n\r\n"
        );
        c1.write_all(req1.as_bytes()).await.unwrap();
        let mut out1 = String::new();
        c1.read_to_string(&mut out1).await.unwrap();
        assert!(out1.contains("403 Forbidden"), "got: {out1}");
        assert!(out1.contains("X-Avalokite-Block: ssrf-private-network"), "got: {out1}");

        // 2. Plain HTTP to localhost (post-DNS lookup_host) -> blocked
        let mut c2 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        let req2 = format!(
            "GET http://localhost:{local_port}/secret HTTP/1.1\r\nHost: localhost:{local_port}\r\n\r\n"
        );
        c2.write_all(req2.as_bytes()).await.unwrap();
        let mut out2 = String::new();
        c2.read_to_string(&mut out2).await.unwrap();
        assert!(out2.contains("403 Forbidden"), "got: {out2}");
        assert!(out2.contains("X-Avalokite-Block: ssrf-private-network"), "got: {out2}");

        // 3. HTTPS CONNECT to cloud metadata / private IPv6 / custom CIDR -> blocked
        for target in ["169.254.169.254:443", "[::1]:443", "203.0.113.9:443"] {
            let mut c = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
                .await
                .unwrap();
            let req = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n");
            c.write_all(req.as_bytes()).await.unwrap();
            let mut out = String::new();
            c.read_to_string(&mut out).await.unwrap();
            assert!(out.contains("403 Forbidden"), "target={target} got={out}");
            assert!(
                out.contains("X-Avalokite-Block: ssrf-private-network"),
                "target={target} got={out}"
            );
        }

        // 4. Explicit host_overrides bypasses SSRF guard cleanly
        let mut overrides = BTreeMap::new();
        overrides.insert("dev-local.test".into(), format!("127.0.0.1:{local_port}"));
        proxy.set_host_overrides(overrides).await;

        let mut c_ok = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        c_ok.write_all(b"GET http://dev-local.test/ok HTTP/1.1\r\nHost: dev-local.test\r\n\r\n")
            .await
            .unwrap();
        let mut out_ok = String::new();
        c_ok.read_to_string(&mut out_ok).await.unwrap();
        assert!(out_ok.ends_with("ALLOWED"), "got: {out_ok}");

        // 5. Hot-reload set_ssrf_guard(false, vec![]) unlocks loopback traffic
        proxy.set_ssrf_guard(false, vec![]).await;
        let mut c_open = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        let req_open = format!(
            "GET http://127.0.0.1:{local_port}/ok HTTP/1.1\r\nHost: 127.0.0.1:{local_port}\r\n\r\n"
        );
        c_open.write_all(req_open.as_bytes()).await.unwrap();
        let mut out_open = String::new();
        c_open.read_to_string(&mut out_open).await.unwrap();
        assert!(out_open.ends_with("ALLOWED"), "got: {out_open}");

        let logs = proxy.recent_traffic(20).await;
        assert!(logs.iter().filter(|e| e.status == "403 SSRF_BLOCKED").count() >= 5);
    }

    #[tokio::test]
    async fn proxy_injects_inpage_devtools_into_html_and_chunked_html_without_touching_json() {
        let srv = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let srv_port = srv.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = srv.accept().await {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                if req.starts_with("GET /html ") {
                    let body = "<!doctype html><html><body><h1>观世音</h1></body></html>";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Security-Policy: script-src 'none'\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                } else if req.starts_with("GET /chunked ") {
                    let part1 = "<html><body><p>Chunked</p>";
                    let part2 = "</body></html>";
                    let chunked = format!(
                        "{:x}\r\n{}\r\n{:x}\r\n{}\r\n0\r\n\r\n",
                        part1.len(),
                        part1,
                        part2.len(),
                        part2
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{}",
                        chunked
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                } else {
                    let body = r#"{"ok":true}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                }
            }
        });

        let proxy = AvatarProxyHandle::start(ProxyConfig::default())
            .await
            .unwrap();
        let dt_js = avk_core::identity_js::build_inpage_devtools_js("TestAvatar", "local", "UA");
        proxy.set_inpage_devtools_js(Some(dt_js)).await;

        // 1. Plain text/html response gets <script data-avk-devtools="1"> before </body>, updated Content-Length, CSP stripped
        let mut c1 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        let req1 = format!(
            "GET http://127.0.0.1:{srv_port}/html HTTP/1.1\r\nHost: 127.0.0.1:{srv_port}\r\nAccept-Encoding: gzip\r\n\r\n"
        );
        c1.write_all(req1.as_bytes()).await.unwrap();
        let mut out1 = String::new();
        c1.read_to_string(&mut out1).await.unwrap();
        let (head1, body1) = out1.split_once("\r\n\r\n").unwrap();
        assert!(body1.contains("<script data-avk-devtools=\"1\">"));
        assert!(body1.contains("慧眼浮窗"));
        assert!(body1.ends_with("</body></html>"));
        assert!(head1.contains(&format!("Content-Length: {}", body1.len())));
        assert!(!head1.to_ascii_lowercase().contains("content-security-policy:"));

        // 2. Chunked text/html is decoded, injected, Transfer-Encoding stripped, exact Content-Length added
        let mut c2 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        let req2 = format!(
            "GET http://127.0.0.1:{srv_port}/chunked HTTP/1.1\r\nHost: 127.0.0.1:{srv_port}\r\n\r\n"
        );
        c2.write_all(req2.as_bytes()).await.unwrap();
        let mut out2 = String::new();
        c2.read_to_string(&mut out2).await.unwrap();
        let (head2, body2) = out2.split_once("\r\n\r\n").unwrap();
        assert!(body2.contains("<p>Chunked</p><script data-avk-devtools=\"1\">"));
        assert!(body2.ends_with("</body></html>"));
        assert!(!head2.to_ascii_lowercase().contains("transfer-encoding:"));
        assert!(head2.contains(&format!("Content-Length: {}", body2.len())));

        // 3. application/json response is untouched
        let mut c3 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        let req3 = format!(
            "GET http://127.0.0.1:{srv_port}/api HTTP/1.1\r\nHost: 127.0.0.1:{srv_port}\r\n\r\n"
        );
        c3.write_all(req3.as_bytes()).await.unwrap();
        let mut out3 = String::new();
        c3.read_to_string(&mut out3).await.unwrap();
        let (_, body3) = out3.split_once("\r\n\r\n").unwrap();
        assert_eq!(body3, r#"{"ok":true}"#);
    }

    #[tokio::test]
    async fn proxy_easylist_blocks_http_and_connect_honors_exceptions_and_hot_reloads() {
        // Local HTTP mock server reachable via host_overrides so allowed requests return 200 OK.
        let srv = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let srv_port = srv.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = srv.accept().await {
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf).await;
                let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK";
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        // Local TCP echo server for allowed CONNECT tunnel verification.
        let tunnel_srv = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tunnel_port = tunnel_srv.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = tunnel_srv.accept().await {
                let mut buf = [0u8; 128];
                if let Ok(n) = s.read(&mut buf).await {
                    if n > 0 {
                        let _ = s.write_all(&buf[..n]).await;
                    }
                }
            }
        });

        let proxy = AvatarProxyHandle::start(ProxyConfig {
            easylist_enabled: true,
            easylist_rules: vec![
                "||ads.example.test^".into(),
                "@@||allow.ads.example.test^".into(),
                "||metrics.third.test^$third-party".into(),
            ],
            ..Default::default()
        })
        .await
        .unwrap();

        let mut overrides = BTreeMap::new();
        overrides.insert("allow.ads.example.test".into(), format!("127.0.0.1:{srv_port}"));
        overrides.insert("metrics.third.test".into(), format!("127.0.0.1:{srv_port}"));
        overrides.insert("ads.example.test".into(), format!("127.0.0.1:{srv_port}"));
        proxy.set_host_overrides(overrides).await;

        // 1. Plain HTTP blocked by EasyList -> 403 + X-Avalokite-Block: easylist + X-Avalokite-Rule
        let mut c1 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        c1.write_all(
            b"GET http://sub.ads.example.test/banner.js HTTP/1.1\r\nHost: sub.ads.example.test\r\n\r\n",
        )
        .await
        .unwrap();
        let mut out1 = String::new();
        c1.read_to_string(&mut out1).await.unwrap();
        assert!(out1.contains("403 Forbidden"), "got: {out1}");
        assert!(out1.contains("X-Avalokite-Block: easylist"), "got: {out1}");
        assert!(out1.contains("X-Avalokite-Rule: ||ads.example.test^"), "got: {out1}");

        // 2. HTTPS CONNECT blocked by EasyList -> 403 + headers
        let mut c2 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        c2.write_all(
            b"CONNECT track.ads.example.test:443 HTTP/1.1\r\nHost: track.ads.example.test:443\r\n\r\n",
        )
        .await
        .unwrap();
        let mut out2 = String::new();
        c2.read_to_string(&mut out2).await.unwrap();
        assert!(out2.contains("403 Forbidden"), "got: {out2}");
        assert!(out2.contains("X-Avalokite-Block: easylist"), "got: {out2}");
        assert!(out2.contains("X-Avalokite-Rule: ||ads.example.test^"), "got: {out2}");

        // 3. Built-in tracker active when easylist_enabled == true in ProxyConfig
        let mut c_bi = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        c_bi.write_all(
            b"CONNECT ad.doubleclick.net:443 HTTP/1.1\r\nHost: ad.doubleclick.net:443\r\n\r\n",
        )
        .await
        .unwrap();
        let mut out_bi = String::new();
        c_bi.read_to_string(&mut out_bi).await.unwrap();
        assert!(out_bi.contains("403 Forbidden"), "got: {out_bi}");
        assert!(out_bi.contains("X-Avalokite-Rule: ||doubleclick.net^"), "got: {out_bi}");

        // 4. `@@` exception rule beats block rule on HTTP!
        let mut c3 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        c3.write_all(
            b"GET http://allow.ads.example.test/ok HTTP/1.1\r\nHost: allow.ads.example.test\r\n\r\n",
        )
        .await
        .unwrap();
        let mut out3 = String::new();
        c3.read_to_string(&mut out3).await.unwrap();
        assert!(out3.ends_with("OK"), "exception should allow HTTP, got: {out3}");

        // 5. `@@` exception rule beats block rule on HTTPS CONNECT!
        let mut tunnel_map = BTreeMap::new();
        tunnel_map.insert(
            "allow.ads.example.test".into(),
            format!("127.0.0.1:{tunnel_port}"),
        );
        tunnel_map.insert("metrics.third.test".into(), format!("127.0.0.1:{srv_port}"));
        tunnel_map.insert("ads.example.test".into(), format!("127.0.0.1:{srv_port}"));
        proxy.set_host_overrides(tunnel_map).await;

        let mut c4 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        c4.write_all(
            b"CONNECT allow.ads.example.test:443 HTTP/1.1\r\nHost: allow.ads.example.test:443\r\n\r\n",
        )
        .await
        .unwrap();
        let mut hdr4 = [0u8; 128];
        let n4 = c4.read(&mut hdr4).await.unwrap();
        assert!(
            String::from_utf8_lossy(&hdr4[..n4]).starts_with("HTTP/1.1 200 Connection Established")
        );
        drop(c4);

        // 6. `$third-party` uses Referer header host
        let mut c5 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        c5.write_all(
            b"GET http://metrics.third.test/hit HTTP/1.1\r\nHost: metrics.third.test\r\nReferer: https://news.other.org/article\r\n\r\n",
        )
        .await
        .unwrap();
        let mut out5 = String::new();
        c5.read_to_string(&mut out5).await.unwrap();
        assert!(out5.contains("403 Forbidden"), "third-party should block, got: {out5}");
        assert!(out5.contains("X-Avalokite-Rule: ||metrics.third.test^$third-party"));

        let mut c6 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        c6.write_all(
            b"GET http://metrics.third.test/hit HTTP/1.1\r\nHost: metrics.third.test\r\nReferer: https://www.third.test/home\r\n\r\n",
        )
        .await
        .unwrap();
        let mut out6 = String::new();
        c6.read_to_string(&mut out6).await.unwrap();
        assert!(out6.ends_with("OK"), "first-party Referer should pass, got: {out6}");

        // Verify traffic log recorded 403 EASYLIST_BLOCKED entries
        let logs = proxy.recent_traffic(20).await;
        assert_eq!(
            logs.iter()
                .filter(|e| e.status == "403 EASYLIST_BLOCKED")
                .count(),
            4
        );

        // 7. Hot-reload set_easylist: disable -> previously blocked host now succeeds!
        let disabled_count = proxy.set_easylist(false, vec![], false).await;
        assert_eq!(disabled_count, 0);

        let mut c7 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        c7.write_all(
            b"GET http://ads.example.test/banner.js HTTP/1.1\r\nHost: ads.example.test\r\n\r\n",
        )
        .await
        .unwrap();
        let mut out7 = String::new();
        c7.read_to_string(&mut out7).await.unwrap();
        assert!(out7.ends_with("OK"), "disabled easylist should allow, got: {out7}");

        // 8. Hot-reload set_easylist with custom rules only (use_builtin_trackers = false)
        let custom_count = proxy
            .set_easylist(true, vec!["||ads.example.test^".into()], false)
            .await;
        assert_eq!(custom_count, 1);

        let mut c8 = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
            .await
            .unwrap();
        c8.write_all(
            b"GET http://ads.example.test/banner.js HTTP/1.1\r\nHost: ads.example.test\r\n\r\n",
        )
        .await
        .unwrap();
        let mut out8 = String::new();
        c8.read_to_string(&mut out8).await.unwrap();
        assert!(out8.contains("403 Forbidden"), "re-enabled rule should block, got: {out8}");
    }

    #[tokio::test]
    async fn proxy_per_host_rate_limiter_enforces_burst_delay_and_hot_reload() {
        let srv = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let srv_port = srv.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = srv.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = s.read(&mut buf).await;
                    let resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK";
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });

        let proxy = AvatarProxyHandle::start(ProxyConfig {
            host_rate_limit_ms: 120,
            host_rate_limit_burst: 2,
            ..Default::default()
        })
        .await
        .unwrap();

        let mut overrides = BTreeMap::new();
        overrides.insert("host-a.test".into(), format!("127.0.0.1:{srv_port}"));
        overrides.insert("host-b.test".into(), format!("127.0.0.1:{srv_port}"));
        proxy.set_host_overrides(overrides).await;

        let send_get = |proxy_port: u16, host: &'static str| async move {
            let mut c = TcpStream::connect(format!("127.0.0.1:{proxy_port}"))
                .await
                .unwrap();
            let req = format!("GET http://{host}/ping HTTP/1.1\r\nHost: {host}\r\n\r\n");
            c.write_all(req.as_bytes()).await.unwrap();
            let mut out = String::new();
            c.read_to_string(&mut out).await.unwrap();
            assert!(out.ends_with("OK"), "got: {out}");
        };

        // First 2 requests to host-a.test fit inside burst=2 and finish quickly
        let t0 = tokio::time::Instant::now();
        send_get(proxy.port, "host-a.test").await;
        send_get(proxy.port, "host-a.test").await;
        assert!(
            t0.elapsed() < Duration::from_millis(90),
            "burst=2 should not stall, got {:?}",
            t0.elapsed()
        );

        // 3rd request to host-a.test must wait >= ~120ms, while host-b.test runs concurrently unblocked!
        let p_port = proxy.port;
        let t_a3 = tokio::spawn(async move {
            let start = tokio::time::Instant::now();
            send_get(p_port, "host-a.test").await;
            start.elapsed()
        });

        tokio::time::sleep(Duration::from_millis(15)).await;
        let tb = tokio::time::Instant::now();
        send_get(proxy.port, "host-b.test").await;
        let elapsed_b = tb.elapsed();
        assert!(
            elapsed_b < Duration::from_millis(80),
            "host-b.test should not be blocked by host-a.test rate limit, got {elapsed_b:?}"
        );

        let elapsed_a3 = t_a3.await.unwrap();
        assert!(
            elapsed_a3 >= Duration::from_millis(100),
            "3rd request to host-a.test should wait >= 100ms, got {elapsed_a3:?}"
        );

        // HTTPS CONNECT tunnels also honor per-host rate limiting (reconfigure to burst=1, delay=100ms)
        proxy.set_rate_limit(100, 1).await;
        let t_conn = tokio::time::Instant::now();
        for _ in 0..2 {
            let mut c = TcpStream::connect(format!("127.0.0.1:{}", proxy.port))
                .await
                .unwrap();
            let req = format!(
                "CONNECT 127.0.0.1:{srv_port} HTTP/1.1\r\nHost: 127.0.0.1:{srv_port}\r\n\r\n"
            );
            c.write_all(req.as_bytes()).await.unwrap();
            let mut hdr = [0u8; 128];
            let n = c.read(&mut hdr).await.unwrap();
            assert!(
                String::from_utf8_lossy(&hdr[..n])
                    .starts_with("HTTP/1.1 200 Connection Established")
            );
        }
        assert!(
            t_conn.elapsed() >= Duration::from_millis(90),
            "2nd CONNECT to 127.0.0.1 should wait >= 90ms, got {:?}",
            t_conn.elapsed()
        );

        // Hot-reload disable via set_rate_limit(0, 1) -> subsequent requests are immediate
        proxy.set_rate_limit(0, 1).await;
        let t_fast = tokio::time::Instant::now();
        send_get(proxy.port, "host-a.test").await;
        send_get(proxy.port, "host-a.test").await;
        send_get(proxy.port, "host-a.test").await;
        assert!(
            t_fast.elapsed() < Duration::from_millis(90),
            "disabled rate limit should not delay, got {:?}",
            t_fast.elapsed()
        );
    }
}
