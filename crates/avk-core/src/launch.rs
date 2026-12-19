use crate::error::{AvkError, Result};
use crate::identity_js::{build_deterministic_freeze_js, build_identity_preload_js};
use crate::model::*;
use crate::recipes::find_builtin_recipe;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Deterministically deduplicate Chromium CLI arguments so later explicit flags cleanly win
/// over earlier defaults while preserving multi-value flags (e.g. `--load-extension`) and
/// non-flag positional URLs in order.
pub fn dedupe_chromium_args(args: Vec<String>) -> Vec<String> {
    fn is_multi_value_flag(key: &str) -> bool {
        matches!(
            key,
            "--load-extension"
                | "--disable-extensions-except"
                | "--enable-features"
                | "--disable-features"
                | "--enable-blink-features"
                | "--disable-blink-features"
                | "--unsafely-treat-insecure-origin-as-secure"
        )
    }

    // Pass 1: record the last index of each single-value `--key` flag.
    let mut last_idx_by_key: HashMap<String, usize> = HashMap::new();
    for (idx, arg) in args.iter().enumerate() {
        if !arg.starts_with("--") || arg == "--" {
            continue;
        }
        let key = arg
            .split_once('=')
            .map(|(k, _)| k)
            .unwrap_or(arg.as_str())
            .to_ascii_lowercase();
        if !is_multi_value_flag(&key) {
            last_idx_by_key.insert(key, idx);
        }
    }

    // Pass 2: emit positional args, distinct multi-value flags, and winning single-value flags.
    let mut seen_multi: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::with_capacity(args.len());
    for (idx, arg) in args.into_iter().enumerate() {
        if !arg.starts_with("--") || arg == "--" {
            out.push(arg);
            continue;
        }
        let key = arg
            .split_once('=')
            .map(|(k, _)| k)
            .unwrap_or(arg.as_str())
            .to_ascii_lowercase();
        if is_multi_value_flag(&key) {
            if seen_multi.insert(arg.clone()) {
                out.push(arg);
            }
        } else if last_idx_by_key.get(&key).copied() == Some(idx) {
            out.push(arg);
        }
    }
    out
}

/// Fully resolved launch specification ready for the OS process launcher.
#[derive(Debug, Clone)]
pub struct LaunchSpec {
    pub avatar_id: String,
    pub kernel_kind: KernelKind,
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub env_overrides: BTreeMap<String, String>,
    pub data_dir: PathBuf,
    pub downloads_dir: PathBuf,
    pub cdp_port: Option<u16>,
    pub local_proxy_port: Option<u16>,
    pub window_mode: WindowMode,
    pub possession_tier: PossessionTier,
    pub memory_limit_mb: Option<u64>,
    pub preload_scripts: Vec<String>,
}

/// Build an exact `LaunchSpec` from an `AvatarProfile` and resolved runtime parameters.
pub fn build_launch_spec(
    profile: &AvatarProfile,
    resolved_exe: PathBuf,
    assigned_cdp_port: Option<u16>,
    assigned_local_proxy_port: Option<u16>,
) -> Result<LaunchSpec> {
    if !resolved_exe.is_file() {
        return Err(AvkError::NotFound(format!(
            "browser executable not found: {}",
            resolved_exe.display()
        )));
    }
    if profile.home.data_dir.trim().is_empty() {
        return Err(AvkError::InvalidArg(
            "avatar home.data_dir must not be empty".into(),
        ));
    }

    let data_dir = PathBuf::from(&profile.home.data_dir);
    std::fs::create_dir_all(&data_dir)?;

    let downloads_dir = profile.home.effective_downloads_dir();
    std::fs::create_dir_all(&downloads_dir)?;

    let mut env_overrides = profile.kernel.env_vars.clone();
    if profile.home.isolate_env_dirs {
        let env_root = data_dir.join("env_home");
        let local_app = env_root.join("AppDataLocal");
        let roaming_app = env_root.join("AppDataRoaming");
        let temp_dir = env_root.join("Temp");
        std::fs::create_dir_all(&local_app)?;
        std::fs::create_dir_all(&roaming_app)?;
        std::fs::create_dir_all(&temp_dir)?;
        env_overrides.insert(
            "LOCALAPPDATA".into(),
            local_app.to_string_lossy().to_string(),
        );
        env_overrides.insert("APPDATA".into(), roaming_app.to_string_lossy().to_string());
        env_overrides.insert("TEMP".into(), temp_dir.to_string_lossy().to_string());
        env_overrides.insert("TMP".into(), temp_dir.to_string_lossy().to_string());
    }

    // Effective proxy endpoint (either avatar's local loopback micro-proxy or direct upstream)
    let effective_proxy = if let Some(lport) = assigned_local_proxy_port {
        Some(format!("http://127.0.0.1:{lport}"))
    } else {
        profile
            .network
            .proxy_url
            .clone()
            .filter(|s| !s.trim().is_empty())
    };

    let mut args: Vec<String> = Vec::new();
    let recipe = profile
        .kernel
        .recipe_id
        .as_deref()
        .and_then(find_builtin_recipe);

    match profile.kernel.kind {
        KernelKind::Gecko => {
            args.push("-no-remote".into());
            args.push("-profile".into());
            args.push(data_dir.to_string_lossy().to_string());
            if let Some(port) = assigned_cdp_port {
                args.push(format!("--remote-debugging-port={port}"));
            }
            if profile.window.mode == WindowMode::Headless {
                args.push("-headless".into());
            }
            let enable_bidi = assigned_cdp_port.is_some()
                || profile
                    .kernel
                    .extra_args
                    .iter()
                    .any(|a| a.starts_with("--remote-debugging-port"));
            write_gecko_user_js(
                &data_dir,
                &downloads_dir,
                profile,
                effective_proxy.as_deref(),
                enable_bidi,
            )?;
            args.extend(profile.kernel.extra_args.clone());
        }
        KernelKind::WebKit => {
            if let Some(px) = &effective_proxy {
                args.push(format!("--proxy={px}"));
            }
            args.extend(profile.kernel.extra_args.clone());
        }
        _ => {
            // Chromium / ExternalChromium / Electron / Custom
            let udd_flag = recipe
                .as_ref()
                .and_then(|r| r.user_data_dir_flag.as_deref())
                .unwrap_or("--user-data-dir");
            args.push(format!("{udd_flag}={}", data_dir.to_string_lossy()));

            if let Some(cache_dir) = &profile.home.cache_dir {
                if !cache_dir.trim().is_empty() {
                    args.push(format!("--disk-cache-dir={cache_dir}"));
                }
            }

            if let Some(port) = assigned_cdp_port {
                let cdp_flag = recipe
                    .as_ref()
                    .and_then(|r| r.cdp_port_flag.as_deref())
                    .unwrap_or("--remote-debugging-port");
                args.push(format!("{cdp_flag}={port}"));
                args.push("--remote-debugging-address=127.0.0.1".into());
                args.push("--remote-allow-origins=*".into());
            }

            if let Some(px) = &effective_proxy {
                let px_flag = recipe
                    .as_ref()
                    .and_then(|r| r.proxy_flag.as_deref())
                    .unwrap_or("--proxy-server");
                args.push(format!("{px_flag}={px}"));
                if !profile.network.proxy_bypass.is_empty() {
                    args.push(format!(
                        "--proxy-bypass-list={}",
                        profile.network.proxy_bypass.join(";")
                    ));
                }
            }

            if profile.network.block_webrtc_leak {
                args.push("--force-webrtc-ip-handling-policy=disable_non_proxied_udp".into());
            }

            if let Some(ua) = &profile.identity.user_agent {
                if !ua.trim().is_empty() {
                    let ua_flag = recipe
                        .as_ref()
                        .and_then(|r| r.ua_flag.as_deref())
                        .unwrap_or("--user-agent");
                    args.push(format!("{ua_flag}={ua}"));
                }
            }

            if let Some(lang) = &profile.identity.locale {
                if !lang.trim().is_empty() {
                    args.push(format!("--lang={lang}"));
                }
            }

            if !profile.extensions.extension_dirs.is_empty() {
                let joined = profile.extensions.extension_dirs.join(",");
                args.push(format!("--load-extension={joined}"));
                args.push(format!("--disable-extensions-except={joined}"));
            }

            if profile.window.mode == WindowMode::Headless
                && !profile
                    .kernel
                    .extra_args
                    .iter()
                    .any(|a| a.starts_with("--headless"))
            {
                args.push("--headless=new".into());
            } else if profile.window.mode == WindowMode::Maximized {
                args.push("--start-maximized".into());
            } else if profile.window.width > 0 && profile.window.height > 0 {
                args.push(format!(
                    "--window-size={},{}",
                    profile.window.width, profile.window.height
                ));
            }

            if profile.window.muted {
                args.push("--mute-audio".into());
            }

            if cfg!(target_os = "windows")
                && matches!(
                    profile.kernel.kind,
                    KernelKind::Chromium | KernelKind::ExternalChromium | KernelKind::Electron
                )
                && (profile.window.gpu_accelerated || profile.window.mode != WindowMode::Headless)
            {
                args.push("--ignore-gpu-blocklist".into());
            }

            args.extend(profile.kernel.extra_args.iter().cloned());
            args = dedupe_chromium_args(args);
        }
    }

    // Startup URLs or single-file HTML mote (微尘)
    if let Some(mote) = &profile.kernel.mote_html_path {
        if !mote.trim().is_empty() {
            let p = Path::new(mote);
            let url = format!(
                "file:///{}",
                p.to_string_lossy().replace('\\', "/").trim_start_matches('/')
            );
            args.push(url);
        }
    } else if !profile.kernel.startup_urls.is_empty() {
        for url in &profile.kernel.startup_urls {
            if !url.trim().is_empty() {
                args.push(url.clone());
            }
        }
    } else if profile.window.mode == WindowMode::Headless
        || profile.window.mode == WindowMode::OffscreenNoActivate
    {
        args.push("about:blank".into());
    }

    // Collect preload scripts: identity shield, optional deterministic freeze shim, then enabled user scripts
    let mut preload_scripts = Vec::new();
    if let Some(id_js) = build_identity_preload_js(&profile.identity) {
        preload_scripts.push(id_js);
    }
    if let Some(freeze_js) = build_deterministic_freeze_js(&profile.identity) {
        preload_scripts.push(freeze_js);
    }
    for s in &profile.extensions.preload_scripts {
        if s.enabled && !s.code.trim().is_empty() {
            preload_scripts.push(s.code.clone());
        }
    }

    Ok(LaunchSpec {
        avatar_id: profile.id.clone(),
        kernel_kind: profile.kernel.kind,
        executable: resolved_exe,
        args,
        env_overrides,
        data_dir,
        downloads_dir,
        cdp_port: assigned_cdp_port,
        local_proxy_port: assigned_local_proxy_port,
        window_mode: profile.window.mode,
        possession_tier: profile.window.possession_tier,
        memory_limit_mb: profile.window.effective_memory_limit_mb(),
        preload_scripts,
    })
}

/// Generate `user.js` inside a Gecko profile directory for WebDriver BiDi, proxy, UA, download dir, and WebRTC overrides.
fn write_gecko_user_js(
    data_dir: &Path,
    downloads_dir: &Path,
    profile: &AvatarProfile,
    effective_proxy: Option<&str>,
    enable_bidi: bool,
) -> Result<()> {
    let mut lines = vec![
        "// Generated by Avalokite (观世音)".to_string(),
        "user_pref(\"browser.shell.checkDefaultBrowser\", false);".to_string(),
        "user_pref(\"toolkit.telemetry.enabled\", false);".to_string(),
        "user_pref(\"browser.download.folderList\", 2);".to_string(),
    ];

    if enable_bidi {
        // 1 = W3C WebDriver BiDi enabled natively on --remote-debugging-port
        lines.push("user_pref(\"remote.active-protocols\", 1);".to_string());
        lines.push("user_pref(\"remote.prefs.recommended\", false);".to_string());
    }

    let dl_q = serde_json::to_string(downloads_dir.to_string_lossy().as_ref())?;
    lines.push(format!("user_pref(\"browser.download.dir\", {dl_q});"));

    if profile.network.block_webrtc_leak {
        lines.push("user_pref(\"media.peerconnection.enabled\", false);".into());
    }

    if let Some(ua) = &profile.identity.user_agent {
        if !ua.trim().is_empty() {
            let q = serde_json::to_string(ua)?;
            lines.push(format!(
                "user_pref(\"general.useragent.override\", {q});"
            ));
        }
    }

    if let Some(px) = effective_proxy {
        if let Some((scheme, host, port)) = parse_simple_proxy(px) {
            lines.push("user_pref(\"network.proxy.type\", 1);".into());
            let hq = serde_json::to_string(&host)?;
            if scheme.starts_with("socks") {
                lines.push(format!("user_pref(\"network.proxy.socks\", {hq});"));
                lines.push(format!("user_pref(\"network.proxy.socks_port\", {port});"));
                lines.push("user_pref(\"network.proxy.socks_remote_dns\", true);".into());
            } else {
                lines.push(format!("user_pref(\"network.proxy.http\", {hq});"));
                lines.push(format!("user_pref(\"network.proxy.http_port\", {port});"));
                lines.push(format!("user_pref(\"network.proxy.ssl\", {hq});"));
                lines.push(format!("user_pref(\"network.proxy.ssl_port\", {port});"));
            }
        }
    }

    if profile.network.seclusion_offline {
        lines.push("user_pref(\"network.proxy.type\", 1);".into());
        lines.push("user_pref(\"network.proxy.http\", \"127.0.0.1\");".into());
        lines.push("user_pref(\"network.proxy.http_port\", 9);".into());
        lines.push("user_pref(\"network.proxy.ssl\", \"127.0.0.1\");".into());
        lines.push("user_pref(\"network.proxy.ssl_port\", 9);".into());
    }

    std::fs::write(data_dir.join("user.js"), lines.join("\n") + "\n")?;
    Ok(())
}

fn parse_simple_proxy(url: &str) -> Option<(String, String, u16)> {
    let (scheme, rest) = if let Some((s, r)) = url.split_once("://") {
        (s.to_lowercase(), r)
    } else {
        ("http".to_string(), url)
    };
    let host_port = rest.rsplit('@').next().unwrap_or(rest);
    let host_port = host_port.split('/').next().unwrap_or(host_port);
    let (host, port_str) = host_port.rsplit_once(':')?;
    let port: u16 = port_str.parse().ok()?;
    Some((scheme, host.to_string(), port))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn needs_local_proxy_detects_network_deepening_fields() {
        let mut p = AvatarProfile::default();
        assert!(!p.needs_local_proxy());

        p.network
            .host_overrides
            .insert("api.example.com".into(), "127.0.0.1:8080".into());
        assert!(p.needs_local_proxy());
        p.network.host_overrides.clear();
        assert!(!p.needs_local_proxy());

        p.network.blocked_hosts.push("*.ads.example".into());
        assert!(p.needs_local_proxy());
        p.network.blocked_hosts.clear();
        assert!(!p.needs_local_proxy());

        p.network.latency_ms = 120;
        assert!(p.needs_local_proxy());
        p.network.latency_ms = 0;
        assert!(!p.needs_local_proxy());

        p.network.block_private_networks = true;
        assert!(p.needs_local_proxy());
        p.network.block_private_networks = false;
        assert!(!p.needs_local_proxy());

        p.network.blocked_cidrs.push("10.0.0.0/8".into());
        assert!(p.needs_local_proxy());
    }

    #[test]
    fn dedupe_chromium_args_keeps_later_override_and_preserves_multivalue_and_urls() {
        let input = vec![
            "--user-data-dir=/tmp/default".to_string(),
            "--window-size=1280,800".to_string(),
            "--user-agent=DefaultUA/1.0".to_string(),
            "--load-extension=/ext/a".to_string(),
            "--mute-audio".to_string(),
            "--headless=new".to_string(),
            "--Window-Size=1920,1080".to_string(),
            "--user-agent=ExplicitUA/2.0".to_string(),
            "--load-extension=/ext/b".to_string(),
            "--load-extension=/ext/a".to_string(),
            "--mute-audio".to_string(),
            "--headless".to_string(),
            "https://example.test/one".to_string(),
            "https://example.test/two".to_string(),
        ];

        let deduped = dedupe_chromium_args(input);

        // Single-value overrides: later wins cleanly without duplicates
        assert_eq!(
            deduped.iter().filter(|a| a.to_ascii_lowercase().starts_with("--window-size=")).count(),
            1
        );
        assert!(deduped.contains(&"--Window-Size=1920,1080".to_string()));
        assert!(!deduped.contains(&"--window-size=1280,800".to_string()));

        assert_eq!(
            deduped.iter().filter(|a| a.starts_with("--user-agent=")).count(),
            1
        );
        assert!(deduped.contains(&"--user-agent=ExplicitUA/2.0".to_string()));

        assert_eq!(
            deduped.iter().filter(|a| a.starts_with("--headless")).count(),
            1
        );
        assert!(deduped.contains(&"--headless".to_string()));

        assert_eq!(
            deduped.iter().filter(|a| *a == "--mute-audio").count(),
            1
        );

        // Multi-value `--load-extension` preserves distinct entries (dedupes exact duplicate)
        let load_exts: Vec<&String> = deduped
            .iter()
            .filter(|a| a.starts_with("--load-extension="))
            .collect();
        assert_eq!(load_exts, vec!["--load-extension=/ext/a", "--load-extension=/ext/b"]);

        // Positional URLs stay preserved at the end in exact order
        assert_eq!(
            &deduped[deduped.len() - 2..],
            &["https://example.test/one".to_string(), "https://example.test/two".to_string()]
        );
    }

    #[test]
    fn windows_chromium_adds_ignore_gpu_blocklist_and_dedupes_user_overrides() {
        let tmp = tempdir().unwrap();
        let fake_exe = tmp.path().join("chrome.exe");
        std::fs::write(&fake_exe, b"stub").unwrap();
        let data_dir = tmp.path().join("chromium_profile");

        let mut p = AvatarProfile::default();
        p.kernel.kind = KernelKind::Chromium;
        p.home.data_dir = data_dir.to_string_lossy().to_string();
        p.window.mode = WindowMode::Normal;
        p.window.gpu_accelerated = true;
        p.window.width = 1280;
        p.window.height = 800;
        p.kernel.extra_args = vec![
            "--window-size=1600,900".into(),
            "--ignore-gpu-blocklist".into(),
        ];

        let spec = build_launch_spec(&p, fake_exe.clone(), Some(9222), None).unwrap();
        assert_eq!(
            spec.args.iter().filter(|a| a.starts_with("--window-size=")).count(),
            1
        );
        assert!(spec.args.contains(&"--window-size=1600,900".to_string()));
        if cfg!(target_os = "windows") {
            assert_eq!(
                spec.args.iter().filter(|a| *a == "--ignore-gpu-blocklist").count(),
                1
            );
        }

        // Headless with gpu_accelerated == false should NOT auto-inject --ignore-gpu-blocklist
        let mut p_headless_nogpu = AvatarProfile::default();
        p_headless_nogpu.kernel.kind = KernelKind::Chromium;
        p_headless_nogpu.home.data_dir = tmp.path().join("hl_nogpu").to_string_lossy().to_string();
        p_headless_nogpu.window.mode = WindowMode::Headless;
        p_headless_nogpu.window.gpu_accelerated = false;
        let spec_hl = build_launch_spec(&p_headless_nogpu, fake_exe, None, None).unwrap();
        assert!(!spec_hl.args.contains(&"--ignore-gpu-blocklist".to_string()));
    }

    #[test]
    fn launch_spec_populates_downloads_dir_memory_limit_and_gecko_user_js() {
        let tmp = tempdir().unwrap();
        let fake_exe = tmp.path().join("firefox.exe");
        std::fs::write(&fake_exe, b"stub").unwrap();
        let data_dir = tmp.path().join("gecko_profile");

        let mut p = AvatarProfile::default();
        p.kernel.kind = KernelKind::Gecko;
        p.home.data_dir = data_dir.to_string_lossy().to_string();
        p.network.block_webrtc_leak = true;
        // Below minimum floor of 256MB -> clamped to 256
        p.window.max_memory_mb = Some(128);

        let spec = build_launch_spec(&p, fake_exe.clone(), None, None).unwrap();
        assert_eq!(spec.memory_limit_mb, Some(256));
        assert_eq!(spec.downloads_dir, data_dir.join("downloads"));
        assert!(spec.downloads_dir.is_dir());

        let user_js = std::fs::read_to_string(data_dir.join("user.js")).unwrap();
        assert!(user_js.contains("user_pref(\"browser.download.folderList\", 2);"));
        assert!(user_js.contains("user_pref(\"browser.download.dir\","));
        assert!(user_js.contains("user_pref(\"media.peerconnection.enabled\", false);"));

        // Custom downloads_dir and >256MB memory quota
        let custom_dl = tmp.path().join("custom_downloads");
        p.home.downloads_dir = Some(custom_dl.to_string_lossy().to_string());
        p.window.max_memory_mb = Some(1024);
        let spec2 = build_launch_spec(&p, fake_exe, None, None).unwrap();
        assert_eq!(spec2.downloads_dir, custom_dl);
        assert!(custom_dl.is_dir());
        assert_eq!(spec2.memory_limit_mb, Some(1024));
    }

    #[test]
    fn gecko_launch_spec_enables_webdriver_bidi_when_port_assigned() {
        let tmp = tempdir().unwrap();
        let fake_exe = tmp.path().join("firefox.exe");
        std::fs::write(&fake_exe, b"stub").unwrap();

        let data_dir_bidi = tmp.path().join("gecko_bidi");
        let mut p = AvatarProfile::default();
        p.kernel.kind = KernelKind::Gecko;
        p.home.data_dir = data_dir_bidi.to_string_lossy().to_string();
        p.window.mode = WindowMode::Headless;

        let spec = build_launch_spec(&p, fake_exe.clone(), Some(9222), None).unwrap();
        assert_eq!(spec.cdp_port, Some(9222));
        assert!(spec.args.contains(&"-no-remote".to_string()));
        assert!(spec.args.contains(&"-headless".to_string()));
        assert!(spec.args.contains(&"--remote-debugging-port=9222".to_string()));

        let user_js = std::fs::read_to_string(data_dir_bidi.join("user.js")).unwrap();
        assert!(user_js.contains("user_pref(\"remote.active-protocols\", 1);"));
        assert!(user_js.contains("user_pref(\"remote.prefs.recommended\", false);"));

        // Without an assigned remote debugging port, BiDi flag and prefs are not emitted
        let data_dir_plain = tmp.path().join("gecko_plain");
        p.home.data_dir = data_dir_plain.to_string_lossy().to_string();
        let spec_plain = build_launch_spec(&p, fake_exe, None, None).unwrap();
        assert!(!spec_plain
            .args
            .iter()
            .any(|a| a.starts_with("--remote-debugging-port")));
        let user_js_plain = std::fs::read_to_string(data_dir_plain.join("user.js")).unwrap();
        assert!(!user_js_plain.contains("remote.active-protocols"));
        assert!(!user_js_plain.contains("remote.prefs.recommended"));
    }

    #[test]
    fn legacy_avatar_profile_json_deserializes_with_defaults() {
        let legacy = r#"{
            "id": "legacy-v001",
            "name": "Legacy",
            "home": { "data_dir": "/tmp/a1" },
            "network": { "use_local_proxy": false },
            "identity": { "user_agent": "Chrome/130.0.0.0" },
            "window": { "width": 1280, "height": 720 }
        }"#;
        let p: AvatarProfile = serde_json::from_str(legacy).unwrap();
        assert!(!p.home.ephemeral);
        assert!(p.home.downloads_dir.is_none());
        assert_eq!(
            p.home.effective_downloads_dir(),
            PathBuf::from("/tmp/a1").join("downloads")
        );
        assert!(p.network.host_overrides.is_empty());
        assert!(p.network.blocked_hosts.is_empty());
        assert_eq!(p.network.latency_ms, 0);
        assert!(p.identity.client_rects_noise_seed.is_none());
        assert!(!p.identity.block_webrtc_js);
        assert!(!p.identity.sanitize_media_devices);
        assert!(!p.identity.deterministic_freeze);
        assert!(p.identity.freeze_epoch_ms.is_none());
        assert!(p.identity.freeze_seed.is_none());
        assert!(!p.identity.freeze_css_animations);
        assert!(!p.extensions.inpage_devtools);
        assert!(p.window.max_memory_mb.is_none());
        assert_eq!(p.window.capture_protection, CaptureProtectionKind::None);
        assert_eq!(p.access.idle_timeout_secs, 0);
        assert!(p.access.cdp_gateway_enabled);
        assert!(p.network.blocked_resource_types.is_empty());
        assert!(!p.network.block_private_networks);
        assert!(p.network.blocked_cidrs.is_empty());
    }
}
