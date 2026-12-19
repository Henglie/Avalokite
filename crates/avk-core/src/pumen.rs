use crate::model::ProtocolRouteRule;
use serde::{Deserialize, Serialize};

/// Three-tier MCP / Pumen permission gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionTier {
    ReadOnly = 1,
    Manage = 2,
    FullAdmin = 3,
}

impl Default for PermissionTier {
    fn default() -> Self {
        Self::Manage
    }
}

/// Pumen (普门) unified RPC request envelope shared by GUI, CLI, MCP, and SDKs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PumenRequest {
    pub command: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

/// Pumen unified RPC response envelope.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PumenResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl PumenResponse {
    pub fn ok(data: serde_json::Value) -> Self {
        Self {
            ok: true,
            data: Some(data),
            error: None,
        }
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(msg.into()),
        }
    }
}

/// Simple wildcard matcher supporting `*` and `?` (case-insensitive).
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_idx, mut match_idx) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Match an incoming URL against ordered protocol route rules ("which avatar opens this link?").
pub fn resolve_protocol_route<'a>(
    url: &str,
    rules: &'a [ProtocolRouteRule],
) -> Option<&'a ProtocolRouteRule> {
    let (scheme, rest) = url.split_once("://").unwrap_or(("https", url));
    let (host_port, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let host = host_port.split(':').next().unwrap_or(host_port);

    rules.iter().find(|r| {
        r.enabled
            && wildcard_match(&r.scheme, scheme)
            && wildcard_match(&r.host_pattern, host)
            && wildcard_match(&r.path_pattern, path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        identity_js::*, kernels::*, pack::*, presets::*, recipes::*, snapshot::*, store::AvkStore,
        *,
    };
    use chrono::Utc;
    use tempfile::tempdir;

    #[test]
    fn wildcard_and_protocol_routing_works() {
        assert!(wildcard_match("*example.com*", "sub.example.com"));
        assert!(wildcard_match("demo", "DEMO"));
        assert!(!wildcard_match("*other.org*", "sub.example.com"));

        let mut r1 = ProtocolRouteRule::default();
        r1.name = "Example Work".into();
        r1.scheme = "https".into();
        r1.host_pattern = "*example.com*".into();
        r1.path_pattern = "*".into();
        r1.target_avatar_id = Some("avatar-example-1".into());

        let mut r2 = ProtocolRouteRule::default();
        r2.name = "Example Custom Scheme".into();
        r2.scheme = "demo".into();
        r2.host_pattern = "*".into();
        r2.action = "ask".into();

        let rules = vec![r1, r2];
        let m1 = resolve_protocol_route("https://sub.example.com/s/abc123", &rules).unwrap();
        assert_eq!(m1.target_avatar_id.as_deref(), Some("avatar-example-1"));

        let m2 = resolve_protocol_route("demo://open/file?id=1", &rules).unwrap();
        assert_eq!(m2.action, "ask");
    }

    #[test]
    fn presets_and_identity_js_generation() {
        let presets = list_official_presets();
        assert_eq!(presets.len(), 4);

        let agent = build_preset_profile("Agent-1", PresetKind::AgentHeaded);
        assert_eq!(agent.window.mode, WindowMode::OffscreenNoActivate);
        assert!(agent
            .kernel
            .extra_args
            .iter()
            .any(|a| a.contains("--window-position")));

        let game = build_preset_profile("Game-1", PresetKind::GameWasm);
        assert!(game.window.wasm_optimized);
        assert!(game
            .kernel
            .extra_args
            .iter()
            .any(|a| a.contains("WebAssemblySimd")));

        let mut id = IdentityComponent::default();
        id.user_agent = Some("Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36".into());
        id.is_mobile = true;
        id.hardware_concurrency = Some(8);
        id.device_memory_gb = Some(8.0);
        id.font_allowlist = vec!["Segoe UI".into(), "Microsoft YaHei".into()];
        id.hide_webdriver = true;

        let ch = derive_client_hints(&id).unwrap();
        assert!(ch.mobile);
        assert_eq!(ch.platform, "Android");
        assert!(ch.brands.iter().any(|b| b.brand == "Google Chrome"));

        let js = build_identity_preload_js(&id).unwrap();
        assert!(js.contains("hardwareConcurrency"));
        assert!(js.contains("document.fonts.check"));
        assert!(js.contains("webdriver"));
    }

    #[test]
    fn store_fajuan_encrypted_roundtrip_and_snapshot() {
        let tmp = tempdir().unwrap();
        let store = AvkStore::open(tmp.path()).unwrap();

        let dualcore_recipe = find_builtin_recipe("universal-dualcore").unwrap();
        let mut p = build_takeover_profile(
            "手机版小号",
            r"C:\Program Files\Example\browser.exe",
            &dualcore_recipe,
            None,
            true,
        );
        p.identity.timezone = Some("Asia/Shanghai".into());
        let saved = store.upsert_avatar(p).unwrap();
        assert!(saved.home.isolate_env_dirs);
        assert!(saved.network.use_local_proxy);
        assert!(saved.identity.is_mobile);

        let loaded = store.get_avatar(&saved.id).unwrap();
        assert_eq!(loaded.name, "手机版小号");
        assert_eq!(store.list_avatars().unwrap().len(), 1);

        // Encrypted Fajuan roundtrip
        let pack_path = tmp.path().join("test.avpack");
        let sem = SemanticState {
            captured_at: Some(Utc::now()),
            tabs: vec![CapturedTab {
                url: "https://example.com/".into(),
                title: "Example".into(),
                scroll_x: 0.0,
                scroll_y: 42.0,
            }],
            cookies: vec![serde_json::json!({"name": "sid", "value": "xyz", "domain": ".example.com"})],
            storage: vec![],
        };
        let mf = export_fajuan(
            &loaded,
            Some(sem.clone()),
            &[ComponentKind::Identity, ComponentKind::Network, ComponentKind::Cookies],
            false,
            Some("secret-pass-002"),
            &pack_path,
        )
        .unwrap();
        assert!(mf.encrypted);
        assert!(import_fajuan(&pack_path, Some("wrong-pass"), None).is_err());

        let (mf2, bundle, _) = import_fajuan(&pack_path, Some("secret-pass-002"), None).unwrap();
        assert_eq!(mf2.avatar_name, "手机版小号");
        assert_eq!(bundle.semantic_state.unwrap().cookies.len(), 1);

        // Snapshot write & load
        let snap = write_snapshot(
            store.snapshots_root(),
            &loaded,
            "freeze-1",
            &sem,
            false,
            "unit test",
        )
        .unwrap();
        store.save_snapshot_meta(&snap).unwrap();
        let (sp, st) = load_snapshot_state(&snap).unwrap();
        assert_eq!(sp.id, loaded.id);
        assert_eq!(st.tabs.len(), 1);
        assert_eq!(store.list_snapshots(Some(&loaded.id)).unwrap().len(), 1);

        // Capability matrix check
        assert!(capability_matrix(KernelKind::Chromium).cdp_full_control);
        assert!(!capability_matrix(KernelKind::WebKit).cdp_full_control);
    }
}
