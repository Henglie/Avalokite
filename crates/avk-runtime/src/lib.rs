//! `avk-runtime` — Unified Avalokite orchestrator coordinating `avk-core`, `avk-cdp`,
//! `avk-proxy`, and `avk-win`, plus the `127.0.0.1` Pumen HTTP command server.

pub mod gateway;
pub mod pumen_bus;

use crate::gateway::{CdpGatewayTarget, WS_HEARTBEAT_SECS};
use avk_cdp::{
    AgentActOptions, BidiSession, CacheStorageInfo, CdpSession, CdpTargetInfo, IndexedDbInfo,
    MarkdownDumpResult, ScreenshotResult, SemanticTreeResult, SiteMirrorResult,
    StructuredDataReport, VisualDiffReport,
};
use avk_core::DEFAULT_PUMEN_PORT;
use avk_core::bookmarks::{
    add_bookmark, delete_bookmark_by_url, export_bookmarks_netscape_html,
    import_bookmarks_netscape_html, merge_bookmarks_from, read_bookmarks, BookmarkMergeResult,
};
use avk_core::cookies_io::{format_netscape_cookies, parse_netscape_cookies};
use avk_core::deconstruct::{
    deconstruct_home_dir, transplant_home_slices, DeconstructedHome, HomeSliceKind,
    TransplantReport,
};
use avk_core::error::{AvkError, Result};
use avk_core::extensions::{inspect_avatar_extensions, inspect_extension_dir};
use avk_core::history::{read_history, HistoryQueryResult};
use avk_core::kernels::{
    capability_matrix, pick_best_chromium_kernel, pick_best_headless_kernel,
    playwright_install_hint, scan_playwright_kernels,
};
use avk_core::launch::{build_launch_spec, LaunchSpec};
use avk_core::library::apply_component_template;
use avk_core::model::*;
use avk_core::pack::{export_fajuan, import_fajuan, transplant_components, FajuanManifest};
use avk_core::prefs::{
    patch_chromium_prefs, read_chromium_pref_path, read_chromium_prefs, ChromiumPrefsPatch,
    ChromiumPrefsSummary,
};
use avk_core::presets::{build_preset_profile, list_official_presets};
use avk_core::pumen::resolve_protocol_route;
use avk_core::recipes::{
    build_takeover_profile, copy_deconstructed_components, find_builtin_recipe,
    inspect_profile_dir, mobile_ua_presets, probe_browser_binary,
};
use avk_core::snapshot::{
    diff_snapshots, load_snapshot_state, restore_snapshot_home_files, write_snapshot,
};
use avk_core::store::AvkStore;
use avk_proxy::fast_fetch::{FastFetchEngine, FastFetchRequest, FastFetchResult};
use avk_proxy::{AvatarProxyHandle, ProxyConfig, TrafficEntry};
use avk_win::{
    apply_agent_offscreen_window, arrange_windows, collect_tree_metrics,
    collect_windows_doctor_checks, discover_browser_profiles, discover_installed_browsers,
    enumerate_process_tree, extract_process_strings, inspect_memory_regions,
    inspect_process_modules, is_anticheat_or_protected, list_tree_windows, protocol_handler_status,
    read_process_memory_preview, register_hkcu_dispatcher, resume_process_tree,
    search_process_memory, send_to_recycle_bin, spawn_managed_browser, suspend_process_tree,
    unregister_hkcu_dispatcher, DiscoveredBrowserProfile, ManagedBrowserProcess, MemoryPreview,
    MemoryRegionInfo, MemorySearchMatch, MemoryStringMatch, ModuleInfo, ProcessNode,
    ProcessTreeMetrics, ProtocolRegistrationStatus, WindowArrangeMode, WindowInfo,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncReadExt;
use tokio::sync::{Mutex, RwLock};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KernelInstallTask {
    pub task_id: String,
    pub target: String,
    /// `"running"` | `"succeeded"` | `"failed"`
    pub status: String,
    pub command: String,
    pub proxy_url: Option<String>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub exit_code: Option<i32>,
    pub log_tail: String,
}

/// Backward-compatible type alias for SQLite-persisted pending link requests.
pub type PendingLinkRequest = PendingLinkRecord;

/// Current Unix epoch timestamp in seconds (monotonic-safe fallback to 0).
pub(crate) fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Active agent session recorder state held in memory until `script.record_stop`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveRecording {
    pub session_id: String,
    pub name: String,
    pub description: String,
    pub avatar_id: Option<String>,
    pub steps: Vec<ScriptStep>,
    pub started_at: String,
}

pub struct LiveInstance {
    pub avatar_id: String,
    pub process: ManagedBrowserProcess,
    pub cdp_port: Option<u16>,
    pub cdp_ws_url: Option<String>,
    /// Persistent primary page CDP session so session-scoped overrides (Timezone, UA/Client Hints,
    /// Locale, Preload Scripts) remain active across navigations without resetting.
    pub primary_cdp: Option<Arc<CdpSession>>,
    /// Persistent native W3C WebDriver BiDi session for Gecko / Firefox avatars.
    pub primary_bidi: Option<Arc<BidiSession>>,
    pub proxy: Option<AvatarProxyHandle>,
    /// Live-reloadable rewrite rules shared with all attached CDP Fetch interceptors.
    pub fetch_rules: Arc<RwLock<Vec<RewriteRule>>>,
    /// Live-reloadable resource-type blocklist shared with all attached CDP Fetch interceptors.
    pub blocked_resource_types: Arc<RwLock<Vec<String>>>,
    /// Active CDP Fetch interceptor tasks (aborted cleanly on stop or drop).
    pub fetch_tasks: Vec<tokio::task::JoinHandle<()>>,
    pub started_at: DateTime<Utc>,
    pub suspended: bool,
    /// Active WebSocket clients currently proxied through the single-port CDP gateway.
    pub active_ws_clients: Arc<AtomicUsize>,
    /// Last Unix epoch second of CDP/Pumen/gateway activity for idle auto-reap.
    pub last_activity_epoch_secs: Arc<AtomicU64>,
    /// Idle timeout in seconds (0 = disabled).
    pub idle_timeout_secs: u64,
    /// Whether this running avatar is exposed on the single-port CDP gateway.
    pub cdp_gateway_enabled: bool,
    /// Whether the Shadow-DOM In-Page Floating DevTools overlay is active on this avatar.
    pub inpage_devtools_injected: bool,
}

impl Drop for LiveInstance {
    fn drop(&mut self) {
        for task in self.fetch_tasks.drain(..) {
            task.abort();
        }
    }
}

pub struct AvalokiteRuntime {
    pub store: AvkStore,
    pub data_root: PathBuf,
    pub kernels_dir: PathBuf,
    pub hook_dll_path: Option<PathBuf>,
    /// Active Pumen HTTP/CDP gateway port (updated when `start_pumen_http_server` binds).
    pub pumen_port: Arc<AtomicU16>,
    /// Active agent session recorder state.
    pub recorder: Arc<Mutex<Option<ActiveRecording>>>,
    /// Pure-Rust browserless Fast Fetch engine with named CookieJars and per-host rate limiting.
    pub fast_fetch: FastFetchEngine,
    live: Mutex<HashMap<String, LiveInstance>>,
    install_tasks: Arc<Mutex<Vec<KernelInstallTask>>>,
}

impl AvalokiteRuntime {
    pub fn open(data_root: PathBuf, kernels_dir: PathBuf, hook_dll_path: Option<PathBuf>) -> Result<Arc<Self>> {
        let store = AvkStore::open(&data_root)?;
        let rt = Arc::new(Self {
            store,
            data_root,
            kernels_dir,
            hook_dll_path,
            pumen_port: Arc::new(AtomicU16::new(DEFAULT_PUMEN_PORT)),
            recorder: Arc::new(Mutex::new(None)),
            fast_fetch: FastFetchEngine::new(),
            live: Mutex::new(HashMap::new()),
            install_tasks: Arc::new(Mutex::new(Vec::new())),
        });
        Self::start_scheduler_loop(rt.clone());
        Self::start_idle_reaper_loop(rt.clone());
        Ok(rt)
    }

    pub fn default_paths() -> (PathBuf, PathBuf, Option<PathBuf>) {
        let data_root = if let Ok(v) = std::env::var("AVALOKITE_DATA_DIR") {
            PathBuf::from(v)
        } else if let Ok(local) = std::env::var("LOCALAPPDATA") {
            PathBuf::from(local).join("Avalokite")
        } else {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(".avalokite")
        };

        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| cwd.clone());

        let kernels_dir = if let Ok(v) = std::env::var("PLAYWRIGHT_BROWSERS_PATH") {
            PathBuf::from(v)
        } else if exe_dir.join("kernels").is_dir() {
            exe_dir.join("kernels")
        } else if cwd.join("kernels").is_dir() {
            cwd.join("kernels")
        } else {
            data_root.join("kernels")
        };

        let hook_candidates = [
            exe_dir.join("AvalokiteHook.dll"),
            cwd.join("build/release/bin/AvalokiteHook.dll"),
            cwd.join("AvalokiteHook.dll"),
        ];
        let hook_dll = hook_candidates.into_iter().find(|p| p.is_file());
        (data_root, kernels_dir, hook_dll)
    }

    fn start_scheduler_loop(rt: Arc<Self>) {
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(30));
            loop {
                ticker.tick().await;
                let Ok(rules) = rt.store.list_schedules() else {
                    continue;
                };
                let now = Utc::now();
                for mut rule in rules {
                    if !rule.enabled || rule.interval_minutes == 0 {
                        continue;
                    }
                    let due = match rule.last_run_at {
                        None => true,
                        Some(last) => (now - last).num_minutes() >= rule.interval_minutes as i64,
                    };
                    if !due {
                        continue;
                    }
                    let res = match rule.action.as_str() {
                        "launch" => rt.launch_avatar(&rule.avatar_id).await.map(|_| ()),
                        "stop" => rt.stop_avatar(&rule.avatar_id).await.map(|_| ()),
                        "restart" => {
                            let _ = rt.stop_avatar(&rule.avatar_id).await;
                            rt.launch_avatar(&rule.avatar_id).await.map(|_| ())
                        }
                        "snapshot" => rt
                            .freeze_snapshot(
                                &rule.avatar_id,
                                &format!("轮回快照 {}", now.format("%m-%d %H:%M")),
                                false,
                                "scheduler",
                            )
                            .await
                            .map(|_| ()),
                        _ => Ok(()),
                    };
                    rule.last_run_at = Some(now);
                    let _ = rt.store.upsert_schedule(rule.clone());
                    let status = if res.is_ok() { "ok" } else { "err" };
                    let _ = rt.store.append_journal(
                        "schedule",
                        Some(&rule.avatar_id),
                        &format!("轮回触发 [{}]: {}", rule.action, status),
                        &rule.name,
                    );
                }
            }
        });
    }

    fn start_idle_reaper_loop(rt: Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(10));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                let _ = rt.reap_idle_avatars_once().await;
            }
        });
    }

    /// Scan all running avatars and cleanly stop any whose `idle_timeout_secs > 0`,
    /// `active_ws_clients == 0`, and `now - last_activity_epoch_secs >= idle_timeout_secs`.
    pub async fn reap_idle_avatars_once(&self) -> Vec<String> {
        let now = now_epoch_secs();
        let candidates: Vec<(String, u64, u64)> = {
            let live = self.live.lock().await;
            live.iter()
                .filter_map(|(id, inst)| {
                    if inst.idle_timeout_secs == 0 {
                        return None;
                    }
                    if inst.active_ws_clients.load(Ordering::Acquire) > 0 {
                        return None;
                    }
                    let last = inst.last_activity_epoch_secs.load(Ordering::Acquire);
                    let idle_for = now.saturating_sub(last);
                    if idle_for >= inst.idle_timeout_secs {
                        Some((id.clone(), idle_for, inst.idle_timeout_secs))
                    } else {
                        None
                    }
                })
                .collect()
        };

        let mut reaped = Vec::new();
        for (avatar_id, idle_for, timeout) in candidates {
            let still_idle = {
                let live = self.live.lock().await;
                live.get(&avatar_id)
                    .map(|inst| {
                        inst.idle_timeout_secs > 0
                            && inst.active_ws_clients.load(Ordering::Acquire) == 0
                            && now_epoch_secs()
                                .saturating_sub(inst.last_activity_epoch_secs.load(Ordering::Acquire))
                                >= inst.idle_timeout_secs
                    })
                    .unwrap_or(false)
            };
            if !still_idle {
                continue;
            }
            if self.stop_avatar(&avatar_id).await.is_ok() {
                let _ = self.store.append_journal(
                    "idle_reap",
                    Some(&avatar_id),
                    &format!("空闲超时自动回收化身 (idle={idle_for}s >= {timeout}s)"),
                    &format!("idle_timeout_secs={timeout}"),
                );
                reaped.push(avatar_id);
            }
        }
        reaped
    }

    // ─── Kernel & Discovery ─────────────────────────────────────────────────

    pub fn list_all_kernels(&self) -> Result<Vec<KernelRecord>> {
        let mut by_exe: HashMap<String, KernelRecord> = HashMap::new();
        for k in scan_playwright_kernels(&self.kernels_dir) {
            by_exe.insert(k.executable_path.to_lowercase(), k);
        }
        for k in discover_installed_browsers() {
            by_exe.entry(k.executable_path.to_lowercase()).or_insert(k);
        }
        for k in self.store.list_registered_kernels()? {
            by_exe.insert(k.executable_path.to_lowercase(), k);
        }
        let mut out: Vec<KernelRecord> = by_exe.into_values().collect();
        out.sort_by(|a, b| a.source.cmp(&b.source).then_with(|| a.name.cmp(&b.name)));
        Ok(out)
    }

    pub fn capability_matrix_all(&self) -> Vec<CapabilityMatrix> {
        vec![
            capability_matrix(KernelKind::Chromium),
            capability_matrix(KernelKind::ExternalChromium),
            capability_matrix(KernelKind::Electron),
            capability_matrix(KernelKind::Gecko),
            capability_matrix(KernelKind::WebKit),
        ]
    }

    pub fn playwright_install_command(&self, target: &str) -> String {
        playwright_install_hint(&self.kernels_dir, target)
    }

    fn resolve_executable(&self, profile: &AvatarProfile) -> Result<PathBuf> {
        if let Some(p) = &profile.kernel.executable_path {
            let pb = PathBuf::from(p);
            if pb.is_file() {
                return Ok(pb);
            }
        }
        let all = self.list_all_kernels()?;
        if let Some(kid) = &profile.kernel.kernel_id {
            if let Some(k) = all.iter().find(|k| &k.id == kid) {
                return Ok(PathBuf::from(&k.executable_path));
            }
        }
        let picked = match profile.kernel.kind {
            KernelKind::Gecko => all.iter().find(|k| k.kind == KernelKind::Gecko),
            KernelKind::WebKit => all.iter().find(|k| k.kind == KernelKind::WebKit),
            _ => {
                if profile.preset == PresetKind::Headless {
                    pick_best_headless_kernel(&all)
                } else {
                    pick_best_chromium_kernel(&all)
                }
            }
        };
        picked
            .map(|k| PathBuf::from(&k.executable_path))
            .ok_or_else(|| {
                AvkError::NotFound(format!(
                    "no browser executable found for kind {:?}; install Playwright kernels or register a browser",
                    profile.kernel.kind
                ))
            })
    }

    // ─── Avatar CRUD, Presets, Batch, Clone, Deconstruct ────────────────────

    pub fn create_from_preset(&self, name: &str, preset: PresetKind) -> Result<AvatarProfile> {
        let profile = build_preset_profile(name, preset);
        let saved = self.store.upsert_avatar(profile)?;
        let _ = self.store.append_journal(
            "create",
            Some(&saved.id),
            &format!("按预设 {:?} 创建化身「{}」", preset, saved.name),
            "",
        );
        Ok(saved)
    }

    pub fn batch_create(
        &self,
        prefix: &str,
        count: usize,
        preset: PresetKind,
        dojo: Option<String>,
    ) -> Result<Vec<AvatarProfile>> {
        let n = count.clamp(1, 100);
        let mut created = Vec::with_capacity(n);
        for i in 1..=n {
            let mut p = build_preset_profile(format!("{prefix}-{i:02}"), preset);
            if let Some(ref d) = dojo {
                if !d.trim().is_empty() {
                    p.dojo = d.clone();
                }
            }
            created.push(self.store.upsert_avatar(p)?);
        }
        let _ = self.store.append_journal(
            "batch_create",
            None,
            &format!("批量创建 {n} 具化身（前缀 {prefix}）"),
            "",
        );
        Ok(created)
    }

    pub fn clone_avatar(
        &self,
        source_id: &str,
        new_name: Option<String>,
        copy_home_files: bool,
    ) -> Result<AvatarProfile> {
        let src = self.store.get_avatar(source_id)?;
        let mut cloned = src.clone();
        cloned.id = uuid::Uuid::new_v4().to_string();
        cloned.name = new_name.unwrap_or_else(|| format!("{} - 副本", src.name));
        cloned.home.data_dir = self
            .store
            .default_avatar_data_dir(&cloned.id)
            .to_string_lossy()
            .to_string();
        cloned.home.downloads_dir = None;
        cloned.access.cdp_port = 0; // force unique port on launch
        cloned.created_at = Utc::now();
        cloned.updated_at = Utc::now();

        if copy_home_files && Path::new(&src.home.data_dir).is_dir() {
            let _ = copy_deconstructed_components(
                Path::new(&src.home.data_dir),
                Path::new(&cloned.home.data_dir),
                &[ComponentKind::Home],
            )?;
        }

        let saved = self.store.upsert_avatar(cloned)?;
        let _ = self.store.append_journal(
            "clone",
            Some(&saved.id),
            &format!("克隆化身「{}」← 「{}」", saved.name, src.name),
            &format!("copy_home_files={copy_home_files}"),
        );
        Ok(saved)
    }

    pub fn swap_avatar_components(
        &self,
        target_id: &str,
        source_id: &str,
        components: &[ComponentKind],
    ) -> Result<AvatarProfile> {
        let source = self.store.get_avatar(source_id)?;
        let mut target = self.store.get_avatar(target_id)?;
        transplant_components(&mut target, &source, components);
        if Path::new(&source.home.data_dir).is_dir() {
            let _ = copy_deconstructed_components(
                Path::new(&source.home.data_dir),
                Path::new(&target.home.data_dir),
                components,
            );
        }
        let saved = self.store.upsert_avatar(target)?;
        let _ = self.store.append_journal(
            "component_swap",
            Some(&saved.id),
            &format!("组件置换：从「{}」移入 {:?}", source.name, components),
            "",
        );
        Ok(saved)
    }

    pub fn takeover_browser(
        &self,
        name: &str,
        executable_path: &str,
        recipe_id: &str,
        source_profile_dir: Option<String>,
        copy_components: &[ComponentKind],
        mobile_emulation: bool,
    ) -> Result<AvatarProfile> {
        let recipes = self.store.list_all_recipes()?;
        let recipe = recipes
            .into_iter()
            .find(|r| r.id == recipe_id)
            .or_else(|| find_builtin_recipe(recipe_id))
            .ok_or_else(|| AvkError::NotFound(format!("adapter recipe {recipe_id}")))?;

        let p = build_takeover_profile(
            name,
            executable_path,
            &recipe,
            source_profile_dir.clone(),
            mobile_emulation,
        );
        let saved = self.store.upsert_avatar(p)?;
        if let Some(src_dir) = source_profile_dir.filter(|s| !s.trim().is_empty()) {
            if !copy_components.is_empty() {
                let _ = copy_deconstructed_components(
                    Path::new(&src_dir),
                    Path::new(&saved.home.data_dir),
                    copy_components,
                )?;
            }
        }
        let _ = self.store.append_journal(
            "takeover",
            Some(&saved.id),
            &format!("接管外部浏览器「{}」(配方 {})", saved.name, recipe.id),
            executable_path,
        );
        Ok(saved)
    }

    pub async fn delete_avatar(&self, avatar_id: &str, delete_data_dir: bool) -> Result<()> {
        let _ = self.stop_avatar(avatar_id).await;
        let profile = self.store.get_avatar(avatar_id)?;
        self.store.delete_avatar(avatar_id)?;
        if delete_data_dir && !profile.home.data_dir.is_empty() {
            let p = Path::new(&profile.home.data_dir);
            if p.exists() {
                send_to_recycle_bin(p)?;
            }
        }
        let _ = self.store.append_journal(
            "delete",
            Some(avatar_id),
            &format!("移除化身「{}」", profile.name),
            &format!("recycle_dir={delete_data_dir}"),
        );
        Ok(())
    }

    // ─── Launch / Stop / Runtime State ──────────────────────────────────────

    pub async fn launch_avatar(&self, avatar_id: &str) -> Result<AvatarRuntimeState> {
        self.launch_avatar_with_urls(avatar_id, None).await
    }

    async fn launch_avatar_with_urls(
        &self,
        avatar_id: &str,
        one_shot_urls: Option<Vec<String>>,
    ) -> Result<AvatarRuntimeState> {
        {
            let mut live = self.live.lock().await;
            if let Some(inst) = live.get_mut(avatar_id) {
                if inst.process.is_alive() {
                    return Ok(self.instance_to_state(inst));
                }
                live.remove(avatar_id);
            }
        }

        let mut profile = self.store.get_avatar(avatar_id)?;
        let resolved_one_shot_urls: Vec<String> = if let Some(urls) = one_shot_urls {
            let clean: Vec<String> = urls
                .into_iter()
                .map(|u| u.trim().to_string())
                .filter(|u| !u.is_empty())
                .collect();
            if !clean.is_empty() {
                // Apply one-shot dispatched URLs ONLY to the ephemeral in-memory launch profile
                // so the user's persisted `startup_urls` in SQLite are never overwritten.
                profile.kernel.mote_html_path = None;
                profile.kernel.startup_urls = clean.clone();
            }
            clean
        } else {
            Vec::new()
        };
        let exe = self.resolve_executable(&profile)?;

        let caps = capability_matrix(profile.kernel.kind);
        let is_gecko = profile.kernel.kind == KernelKind::Gecko;
        let cdp_port = if profile.access.enable_cdp
            && (caps.cdp_full_control
                || caps.webdriver_bidi
                || is_gecko)
        {
            let p = if profile.access.cdp_port != 0 {
                profile.access.cdp_port
            } else {
                allocate_ephemeral_port()?
            };
            Some(p)
        } else {
            None
        };

        // Prepare optional In-Page Floating DevTools overlay payload once.
        let inpage_devtools_js = if profile.extensions.inpage_devtools {
            Some(avk_core::identity_js::build_inpage_devtools_js(
                &profile.name,
                profile.network.proxy_url.as_deref().unwrap_or("direct"),
                profile.identity.user_agent.as_deref().unwrap_or("default"),
            ))
        } else {
            None
        };

        // Start per-avatar local loopback micro-proxy whenever any proxy feature OR in-page DevTools
        // is configured. For non-CDP/non-BiDi kernels (WebKit/Custom or CDP disabled), proxy injects
        // the overlay into plain HTTP HTML; for CDP/BiDi-capable kernels, preload scripts inject cleanly.
        let need_local_proxy = profile.needs_local_proxy() || profile.extensions.inpage_devtools;
        let proxy_devtools_js =
            if (!caps.cdp_full_control && !caps.webdriver_bidi) || cdp_port.is_none() {
                inpage_devtools_js.clone()
            } else {
                None
            };
        let proxy_handle = if need_local_proxy {
            let px = AvatarProxyHandle::start(ProxyConfig {
                upstream_url: profile.network.proxy_url.clone(),
                seclusion_offline: profile.network.seclusion_offline,
                rewrite_rules: profile.network.rewrite_rules.clone(),
                block_private_networks: profile.network.block_private_networks,
                blocked_cidrs: profile.network.blocked_cidrs.clone(),
                inpage_devtools_js: proxy_devtools_js,
                easylist_enabled: profile.network.easylist_enabled,
                easylist_rules: profile.network.easylist_rules.clone(),
                host_rate_limit_ms: profile.network.host_rate_limit_ms,
                host_rate_limit_burst: profile.network.host_rate_limit_burst,
            })
            .await?;
            px.set_host_overrides(profile.network.host_overrides.clone())
                .await;
            px.set_blocked_hosts(profile.network.blocked_hosts.clone())
                .await;
            px.set_latency_ms(profile.network.latency_ms).await;
            Some(px)
        } else {
            None
        };
        let local_proxy_port = proxy_handle.as_ref().map(|h| h.port);

        let spec = build_launch_spec(&profile, exe, cdp_port, local_proxy_port)?;
        let is_chromium_family =
            !matches!(profile.kernel.kind, KernelKind::Gecko | KernelKind::WebKit);
        if is_chromium_family {
            let _ = std::fs::create_dir_all(&spec.downloads_dir);
        }
        let proc = spawn_managed_browser(&spec, self.hook_dll_path.as_deref())?;
        if let Some(mb) = spec.memory_limit_mb {
            if let Err(e) = proc.set_job_memory_limit(mb) {
                tracing::warn!(
                    "Failed to apply Job Object memory limit ({mb} MB) for avatar {}: {}",
                    avatar_id,
                    e
                );
            }
        }
        let root_pid = proc.pid;

        // If AgentHeaded (offscreen no-activate), push window offscreen once created
        if profile.window.mode == WindowMode::OffscreenNoActivate {
            let w = profile.window.width as i32;
            let h = profile.window.height as i32;
            tokio::spawn(async move {
                for _ in 0..8 {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    if let Ok(n) = apply_agent_offscreen_window(root_pid, w, h) {
                        if n > 0 {
                            break;
                        }
                    }
                }
            });
        }

        // Connect native WebDriver BiDi (Gecko/Firefox) OR CDP (Chromium/ExternalChromium/Electron)
        // and keep a persistent session alive so preload scripts and overrides stay active.
        let mut cdp_ws_url = None;
        let mut primary_cdp = None;
        let mut primary_bidi: Option<Arc<BidiSession>> = None;
        let fetch_rules = Arc::new(RwLock::new(profile.network.rewrite_rules.clone()));
        let blocked_resource_types =
            Arc::new(RwLock::new(profile.network.blocked_resource_types.clone()));
        let has_fetch_work = !profile.network.rewrite_rules.is_empty()
            || !profile.network.blocked_resource_types.is_empty();
        let mut fetch_tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();
        let mut attached_fetch_ws: HashSet<String> = HashSet::new();
        if is_gecko {
            if let Some(port) = cdp_port {
                if let Ok(bidi) = avk_cdp::wait_for_bidi(port, Duration::from_secs(12)).await {
                    for js in &spec.preload_scripts {
                        if !js.trim().is_empty() {
                            let _ = bidi.add_preload_script(js).await;
                        }
                    }
                    if let Some(ref dt_js) = inpage_devtools_js {
                        if !dt_js.trim().is_empty() {
                            let _ = bidi.add_preload_script(dt_js).await;
                        }
                    }
                    cdp_ws_url = Some(format!("ws://127.0.0.1:{port}/session"));

                    let initial_urls: Vec<&str> = if !resolved_one_shot_urls.is_empty() {
                        resolved_one_shot_urls.iter().map(String::as_str).collect()
                    } else {
                        profile
                            .kernel
                            .startup_urls
                            .iter()
                            .map(|u| u.trim())
                            .filter(|u| !u.is_empty())
                            .collect()
                    };
                    if let Some(&first_url) = initial_urls.first() {
                        if !first_url.eq_ignore_ascii_case("about:blank") {
                            let mut navigated_first = false;
                            if let Ok(tabs) = bidi.list_tabs().await {
                                if let Some(first_tab) = tabs.first() {
                                    if first_tab.url.is_empty()
                                        || first_tab.url.eq_ignore_ascii_case("about:blank")
                                    {
                                        let _ = bidi
                                            .navigate(&first_tab.id, first_url, "complete")
                                            .await;
                                    }
                                    navigated_first = true;
                                }
                            }
                            if !navigated_first {
                                if let Ok(ctx) = bidi.default_context().await {
                                    let _ = bidi.navigate(&ctx, first_url, "complete").await;
                                }
                            }
                        }
                    }

                    primary_bidi = Some(bidi);
                }
            }
        } else if let Some(port) = cdp_port {
            if let Ok(ver) = avk_cdp::wait_for_cdp(port, Duration::from_secs(8)).await {
                cdp_ws_url = ver.ws_url;
                for _ in 0..10 {
                    if let Ok(sess) = CdpSession::connect_first_page(port).await {
                        let mut extra_scripts: Vec<String> = Vec::new();
                        if let Some(freeze_js) =
                            avk_core::identity_js::build_deterministic_freeze_js(&profile.identity)
                        {
                            extra_scripts.push(freeze_js);
                        }
                        for s in &profile.extensions.preload_scripts {
                            if s.enabled && !s.code.trim().is_empty() {
                                extra_scripts.push(s.code.clone());
                            }
                        }
                        if let Some(ref dt_js) = inpage_devtools_js {
                            extra_scripts.push(dt_js.clone());
                        }
                        let _ = sess.apply_identity(&profile.identity, &extra_scripts).await;
                        if is_chromium_family {
                            let dl_path = spec.downloads_dir.to_string_lossy().to_string();
                            if let Err(e) = sess.set_download_dir(&dl_path).await {
                                tracing::debug!(
                                    "Best-effort set_download_dir({}) skipped for avatar {}: {}",
                                    dl_path,
                                    avatar_id,
                                    e
                                );
                            }
                        }
                        // Attach live-reloadable HTTP+HTTPS CDP Fetch interceptor (rewrite rules +
                        // resource-type blocking) BEFORE one-shot navigations.
                        if has_fetch_work {
                            if let Ok(tabs) = avk_cdp::list_page_tabs(port).await {
                                for tab in tabs {
                                    if let Some(ws) = tab.ws_url {
                                        if attached_fetch_ws.insert(ws.clone()) {
                                            if let Ok(handle) =
                                                avk_cdp::spawn_cdp_fetch_interceptor_live_v2(
                                                    ws,
                                                    fetch_rules.clone(),
                                                    blocked_resource_types.clone(),
                                                )
                                                .await
                                            {
                                                fetch_tasks.push(handle);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        // Ensure one-shot dispatched URLs always navigate reliably even when
                        // headless Chromium races initial CLI URL navigation against CDP attach.
                        if let Some(first_url) = resolved_one_shot_urls.first() {
                            let already_loaded = avk_cdp::list_page_tabs(port)
                                .await
                                .map(|tabs| {
                                    tabs.iter().any(|t| {
                                        !t.url.is_empty()
                                            && t.url != "about:blank"
                                            && t.url.starts_with(first_url)
                                    })
                                })
                                .unwrap_or(false);
                            if !already_loaded {
                                let _ = sess.navigate(first_url).await;
                            }
                            for extra_url in resolved_one_shot_urls.iter().skip(1) {
                                if let Ok(extra_tab) = avk_cdp::open_tab(port, extra_url).await {
                                    if has_fetch_work {
                                        if let Some(ws) = extra_tab.ws_url {
                                            if attached_fetch_ws.insert(ws.clone()) {
                                                if let Ok(handle) =
                                                    avk_cdp::spawn_cdp_fetch_interceptor_live_v2(
                                                        ws,
                                                        fetch_rules.clone(),
                                                        blocked_resource_types.clone(),
                                                    )
                                                    .await
                                                {
                                                    fetch_tasks.push(handle);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        primary_cdp = Some(Arc::new(sess));
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(120)).await;
                }
                // Fallback attachment in case tabs appeared right after primary session loop
                if has_fetch_work && fetch_tasks.is_empty() {
                    if let Ok(tabs) = avk_cdp::list_page_tabs(port).await {
                        for tab in tabs {
                            if let Some(ws) = tab.ws_url {
                                if attached_fetch_ws.insert(ws.clone()) {
                                    if let Ok(handle) =
                                        avk_cdp::spawn_cdp_fetch_interceptor_live_v2(
                                            ws,
                                            fetch_rules.clone(),
                                            blocked_resource_types.clone(),
                                        )
                                        .await
                                    {
                                        fetch_tasks.push(handle);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // If inpage_devtools was requested and neither CDP nor BiDi attached, ensure proxy HTML injection is armed.
        if let (Some(ref dt_js), None, None, Some(ref px)) =
            (&inpage_devtools_js, &primary_cdp, &primary_bidi, &proxy_handle)
        {
            px.set_inpage_devtools_js(Some(dt_js.clone())).await;
        }
        let inpage_devtools_injected = profile.extensions.inpage_devtools
            && (primary_cdp.is_some() || primary_bidi.is_some() || proxy_handle.is_some());

        let now_secs = now_epoch_secs();
        let inst = LiveInstance {
            avatar_id: avatar_id.to_string(),
            process: proc,
            cdp_port,
            cdp_ws_url,
            primary_cdp,
            primary_bidi,
            proxy: proxy_handle,
            fetch_rules,
            blocked_resource_types,
            fetch_tasks,
            started_at: Utc::now(),
            suspended: false,
            active_ws_clients: Arc::new(AtomicUsize::new(0)),
            last_activity_epoch_secs: Arc::new(AtomicU64::new(now_secs)),
            idle_timeout_secs: profile.access.idle_timeout_secs,
            cdp_gateway_enabled: profile.access.cdp_gateway_enabled,
            inpage_devtools_injected,
        };
        let state = self.instance_to_state(&inst);
        self.live.lock().await.insert(avatar_id.to_string(), inst);

        let _ = self.store.append_journal(
            "launch",
            Some(avatar_id),
            &format!("启动化身「{}」(PID {})", profile.name, root_pid),
            &format!("cdp={:?} local_proxy={:?}", cdp_port, local_proxy_port),
        );
        Ok(state)
    }

    pub async fn stop_avatar(&self, avatar_id: &str) -> Result<bool> {
        let inst = self.live.lock().await.remove(avatar_id);
        let was_running = inst.is_some();
        let stopped_pid = inst.as_ref().map(|i| i.process.pid);
        if let Some(mut inst) = inst {
            for task in inst.fetch_tasks.drain(..) {
                task.abort();
            }
            if let Some(cdp) = inst.primary_cdp.take() {
                let _ = tokio::time::timeout(
                    Duration::from_millis(1200),
                    cdp.send("Browser.close", json!({})),
                )
                .await;
                let deadline = tokio::time::Instant::now() + Duration::from_millis(600);
                while inst.process.is_alive() && tokio::time::Instant::now() < deadline {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
            if let Some(bidi) = inst.primary_bidi.take() {
                let _ = tokio::time::timeout(
                    Duration::from_millis(1200),
                    bidi.end_session(),
                )
                .await;
                let deadline = tokio::time::Instant::now() + Duration::from_millis(600);
                while inst.process.is_alive() && tokio::time::Instant::now() < deadline {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
            if let Some(proxy) = inst.proxy.take() {
                proxy.stop();
            }
            inst.process.terminate();
            drop(inst);
        }

        let mut ephemeral_recycled = false;
        if let Ok(profile) = self.store.get_avatar(avatar_id) {
            if profile.home.ephemeral && !profile.home.data_dir.trim().is_empty() {
                let data_path = PathBuf::from(&profile.home.data_dir);
                if data_path.exists() {
                    if was_running {
                        tokio::time::sleep(Duration::from_millis(150)).await;
                    }
                    match send_to_recycle_bin(&data_path) {
                        Ok(()) => {
                            ephemeral_recycled = true;
                            tracing::info!(
                                "Ephemeral avatar {} data_dir moved to Recycle Bin: {}",
                                avatar_id,
                                data_path.display()
                            );
                        }
                        Err(first_err) => {
                            if data_path.exists() {
                                tokio::time::sleep(Duration::from_millis(250)).await;
                                match send_to_recycle_bin(&data_path) {
                                    Ok(()) => {
                                        ephemeral_recycled = true;
                                        tracing::info!(
                                            "Ephemeral avatar {} data_dir moved to Recycle Bin on retry: {}",
                                            avatar_id,
                                            data_path.display()
                                        );
                                    }
                                    Err(retry_err) => {
                                        tracing::warn!(
                                            "Best-effort ephemeral recycle failed for avatar {} ({}): first={}, retry={}",
                                            avatar_id,
                                            data_path.display(),
                                            first_err,
                                            retry_err
                                        );
                                    }
                                }
                            } else {
                                ephemeral_recycled = true;
                            }
                        }
                    }
                }
            }
        }

        if let Some(pid) = stopped_pid {
            let _ = self.store.append_journal(
                "stop",
                Some(avatar_id),
                &format!("停止化身 (PID {})", pid),
                &format!("ephemeral_recycled={ephemeral_recycled}"),
            );
        }
        Ok(ephemeral_recycled)
    }

    pub async fn stop_all_avatars(&self) -> usize {
        let ids: Vec<String> = self.live.lock().await.keys().cloned().collect();
        let n = ids.len();
        for id in ids {
            let _ = self.stop_avatar(&id).await;
        }
        n
    }

    pub async fn runtime_states(&self) -> Vec<AvatarRuntimeState> {
        let mut live = self.live.lock().await;
        let dead: Vec<String> = live
            .iter_mut()
            .filter_map(|(k, v)| if !v.process.is_alive() { Some(k.clone()) } else { None })
            .collect();
        for d in dead {
            live.remove(&d);
        }
        live.values().map(|i| self.instance_to_state(i)).collect()
    }

    fn instance_to_state(&self, inst: &LiveInstance) -> AvatarRuntimeState {
        let tree = enumerate_process_tree(inst.process.pid).unwrap_or_default();
        let mem: f64 = tree.iter().map(|n| n.working_set_mb).sum();
        AvatarRuntimeState {
            avatar_id: inst.avatar_id.clone(),
            running: true,
            suspended: inst.suspended,
            pid: Some(inst.process.pid),
            cdp_port: inst.cdp_port,
            cdp_ws_url: inst.cdp_ws_url.clone(),
            local_proxy_port: inst.proxy.as_ref().map(|p| p.port),
            started_at: Some(inst.started_at),
            memory_mb: Some((mem * 10.0).round() / 10.0),
            process_count: Some(tree.len().max(1) as u32),
            effective_tier: inst.process.effective_tier,
        }
    }

    async fn require_cdp_port(&self, avatar_id: &str) -> Result<u16> {
        let live = self.live.lock().await;
        let inst = live
            .get(avatar_id)
            .ok_or_else(|| AvkError::NotFound(format!("avatar {avatar_id} is not running")))?;
        inst.last_activity_epoch_secs
            .store(now_epoch_secs(), Ordering::Release);
        if inst.primary_bidi.is_some() && inst.primary_cdp.is_none() {
            return Err(AvkError::Unsupported(format!(
                "avatar {avatar_id} uses WebDriver BiDi (not Chromium CDP)"
            )));
        }
        inst.cdp_port.ok_or_else(|| {
            AvkError::Unsupported(format!("avatar {avatar_id} has no active CDP port"))
        })
    }

    async fn resolve_control_backend(&self, avatar_id: &str) -> Result<ControlBackend> {
        let live = self.live.lock().await;
        let inst = live
            .get(avatar_id)
            .ok_or_else(|| AvkError::NotFound(format!("avatar {avatar_id} is not running")))?;
        inst.last_activity_epoch_secs
            .store(now_epoch_secs(), Ordering::Release);
        if inst.primary_cdp.is_none() {
            if let Some(ref bidi) = inst.primary_bidi {
                return Ok(ControlBackend::Bidi(bidi.clone()));
            }
        }
        if let Some(port) = inst.cdp_port {
            return Ok(ControlBackend::Cdp(port));
        }
        Err(AvkError::Unsupported(format!(
            "avatar {avatar_id} has no active CDP or WebDriver BiDi session"
        )))
    }

    pub(crate) async fn sync_live_access_config(
        &self,
        avatar_id: &str,
        idle_timeout_secs: u64,
        cdp_gateway_enabled: bool,
    ) {
        if let Some(inst) = self.live.lock().await.get_mut(avatar_id) {
            inst.idle_timeout_secs = idle_timeout_secs;
            inst.cdp_gateway_enabled = cdp_gateway_enabled;
        }
    }

    pub(crate) async fn lookup_cdp_gateway(&self, avatar_id: &str) -> Option<CdpGatewayTarget> {
        let mut live = self.live.lock().await;
        let inst = live.get_mut(avatar_id)?;
        if !inst.process.is_alive() {
            live.remove(avatar_id);
            return None;
        }
        if !inst.cdp_gateway_enabled {
            return None;
        }
        let cdp_port = inst.cdp_port?;
        let protocol = if inst.primary_bidi.is_some() && inst.primary_cdp.is_none() {
            "webdriver_bidi"
        } else {
            "cdp"
        };
        Some(CdpGatewayTarget {
            cdp_port,
            protocol,
            active_ws_clients: inst.active_ws_clients.clone(),
            last_activity_epoch_secs: inst.last_activity_epoch_secs.clone(),
        })
    }

    async fn require_root_pid(&self, avatar_id: &str) -> Result<u32> {
        let live = self.live.lock().await;
        let inst = live
            .get(avatar_id)
            .ok_or_else(|| AvkError::NotFound(format!("avatar {avatar_id} is not running")))?;
        Ok(inst.process.pid)
    }

    // ─── Live Browser Editing (Tabs, Cookies, Storage, Cache, Identity, Geek) ─

    pub async fn list_tabs(&self, avatar_id: &str) -> Result<Vec<CdpTargetInfo>> {
        match self.resolve_control_backend(avatar_id).await? {
            ControlBackend::Bidi(bidi) => bidi.list_tabs().await,
            ControlBackend::Cdp(port) => avk_cdp::list_page_tabs(port).await,
        }
    }

    pub async fn open_tab(&self, avatar_id: &str, url: &str) -> Result<CdpTargetInfo> {
        let maybe_bidi = {
            let live = self.live.lock().await;
            let inst = live
                .get(avatar_id)
                .ok_or_else(|| AvkError::NotFound(format!("avatar {avatar_id} is not running")))?;
            inst.last_activity_epoch_secs
                .store(now_epoch_secs(), Ordering::Release);
            if inst.primary_cdp.is_none() {
                inst.primary_bidi.clone()
            } else {
                None
            }
        };
        if let Some(bidi) = maybe_bidi {
            return bidi.open_tab(url).await;
        }

        let (port, fetch_rules, blocked_types) = {
            let live = self.live.lock().await;
            let inst = live
                .get(avatar_id)
                .ok_or_else(|| AvkError::NotFound(format!("avatar {avatar_id} is not running")))?;
            inst.last_activity_epoch_secs
                .store(now_epoch_secs(), Ordering::Release);
            let port = inst.cdp_port.ok_or_else(|| {
                AvkError::Unsupported(format!("avatar {avatar_id} has no active CDP port"))
            })?;
            (
                port,
                inst.fetch_rules.clone(),
                inst.blocked_resource_types.clone(),
            )
        };
        let tab = avk_cdp::open_tab(port, url).await?;
        let has_fetch_work =
            !fetch_rules.read().await.is_empty() || !blocked_types.read().await.is_empty();
        if has_fetch_work {
            if let Some(ref ws) = tab.ws_url {
                if let Ok(handle) = avk_cdp::spawn_cdp_fetch_interceptor_live_v2(
                    ws.clone(),
                    fetch_rules,
                    blocked_types,
                )
                .await
                {
                    let mut live = self.live.lock().await;
                    if let Some(inst) = live.get_mut(avatar_id) {
                        inst.fetch_tasks.retain(|t| !t.is_finished());
                        inst.fetch_tasks.push(handle);
                    } else {
                        handle.abort();
                    }
                }
            }
        }
        Ok(tab)
    }

    pub async fn close_tab(&self, avatar_id: &str, tab_id: &str) -> Result<String> {
        match self.resolve_control_backend(avatar_id).await? {
            ControlBackend::Bidi(bidi) => {
                bidi.close_tab(tab_id).await?;
                Ok("closed".to_string())
            }
            ControlBackend::Cdp(port) => avk_cdp::close_tab(port, tab_id).await,
        }
    }

    pub async fn navigate_tab(&self, avatar_id: &str, tab_id: Option<&str>, url: &str) -> Result<Value> {
        match self.resolve_control_backend(avatar_id).await? {
            ControlBackend::Bidi(bidi) => {
                let ctx = resolve_bidi_context(&bidi, tab_id).await?;
                bidi.navigate(&ctx, url, "complete").await
            }
            ControlBackend::Cdp(port) => {
                let sess = CdpSession::connect_tab(port, tab_id).await?;
                sess.navigate(url).await
            }
        }
    }

    pub async fn get_cookies(&self, avatar_id: &str) -> Result<Vec<Value>> {
        match self.resolve_control_backend(avatar_id).await? {
            ControlBackend::Bidi(bidi) => bidi.get_all_cookies().await,
            ControlBackend::Cdp(port) => {
                let sess = CdpSession::connect_first_page(port).await?;
                sess.get_all_cookies().await
            }
        }
    }

    pub async fn set_cookies(&self, avatar_id: &str, cookies: Vec<Value>) -> Result<usize> {
        match self.resolve_control_backend(avatar_id).await? {
            ControlBackend::Bidi(bidi) => bidi.set_cookies(&cookies).await,
            ControlBackend::Cdp(port) => {
                let sess = CdpSession::connect_first_page(port).await?;
                sess.set_cookies(cookies).await
            }
        }
    }

    pub async fn delete_cookie(
        &self,
        avatar_id: &str,
        name: &str,
        domain: Option<&str>,
        url: Option<&str>,
    ) -> Result<()> {
        match self.resolve_control_backend(avatar_id).await? {
            ControlBackend::Bidi(bidi) => {
                let fallback_host = url.and_then(extract_url_host);
                let effective_domain = domain
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or(fallback_host);
                bidi.delete_cookies(name, effective_domain).await
            }
            ControlBackend::Cdp(port) => {
                let sess = CdpSession::connect_first_page(port).await?;
                sess.delete_cookies(name, domain, url).await
            }
        }
    }

    pub async fn clear_cache(&self, avatar_id: &str) -> Result<()> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_first_page(port).await?;
        sess.clear_cache().await
    }

    pub async fn clear_browsing_data(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        clear_cookies: bool,
        clear_cache: bool,
        clear_storage: bool,
        origin: Option<&str>,
    ) -> Result<Value> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        sess.clear_browsing_data(clear_cookies, clear_cache, clear_storage, origin)
            .await
    }

    pub async fn get_storage(&self, avatar_id: &str, tab_id: Option<&str>) -> Result<OriginStorage> {
        match self.resolve_control_backend(avatar_id).await? {
            ControlBackend::Bidi(bidi) => {
                let ctx = resolve_bidi_context(&bidi, tab_id).await?;
                bidi.get_storage(&ctx).await
            }
            ControlBackend::Cdp(port) => {
                let sess = CdpSession::connect_tab(port, tab_id).await?;
                sess.get_storage().await
            }
        }
    }

    pub async fn set_storage(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        kind: &str,
        key: &str,
        value: &str,
    ) -> Result<()> {
        match self.resolve_control_backend(avatar_id).await? {
            ControlBackend::Bidi(bidi) => {
                let ctx = resolve_bidi_context(&bidi, tab_id).await?;
                bidi.set_storage_item(&ctx, kind, key, value).await
            }
            ControlBackend::Cdp(port) => {
                let sess = CdpSession::connect_tab(port, tab_id).await?;
                sess.set_storage_item(kind, key, value).await
            }
        }
    }

    pub async fn eval_js(&self, avatar_id: &str, tab_id: Option<&str>, expr: &str) -> Result<Value> {
        match self.resolve_control_backend(avatar_id).await? {
            ControlBackend::Bidi(bidi) => {
                let ctx = resolve_bidi_context(&bidi, tab_id).await?;
                bidi.eval_js(&ctx, expr).await
            }
            ControlBackend::Cdp(port) => {
                let sess = CdpSession::connect_tab(port, tab_id).await?;
                sess.eval_js(expr).await
            }
        }
    }

    pub async fn cdp_raw(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        sess.send(method, params).await
    }

    pub async fn replace_page(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        html: &str,
    ) -> Result<()> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        sess.replace_page_content(html).await
    }

    pub async fn screenshot(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        format: &str,
        full_page: bool,
    ) -> Result<String> {
        match self.resolve_control_backend(avatar_id).await? {
            ControlBackend::Bidi(bidi) => {
                let ctx = resolve_bidi_context(&bidi, tab_id).await?;
                bidi.capture_screenshot(&ctx).await
            }
            ControlBackend::Cdp(port) => {
                let sess = CdpSession::connect_tab(port, tab_id).await?;
                sess.capture_screenshot(format, full_page).await
            }
        }
    }

    pub async fn agent_click(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        x: f64,
        y: f64,
        button: &str,
    ) -> Result<()> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        sess.dispatch_click(x, y, button).await
    }

    pub async fn agent_type(&self, avatar_id: &str, tab_id: Option<&str>, text: &str) -> Result<()> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        sess.dispatch_type_text(text).await
    }

    pub async fn agent_key(&self, avatar_id: &str, tab_id: Option<&str>, key: &str) -> Result<()> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        sess.dispatch_key(key).await
    }

    // ─── Local Micro-Proxy Hot Control ──────────────────────────────────────

    pub async fn set_seclusion(&self, avatar_id: &str, offline: bool) -> Result<()> {
        let mut p = self.store.get_avatar(avatar_id)?;
        p.network.seclusion_offline = offline;
        if offline {
            p.network.use_local_proxy = true;
        }
        self.store.upsert_avatar(p)?;
        if let Some(inst) = self.live.lock().await.get(avatar_id) {
            if let Some(ref px) = inst.proxy {
                px.set_seclusion(offline).await;
            }
        }
        Ok(())
    }

    async fn ensure_live_fetch_interceptors_attached(&self, avatar_id: &str) {
        let attach_info = {
            let mut live = self.live.lock().await;
            if let Some(inst) = live.get_mut(avatar_id) {
                inst.fetch_tasks.retain(|t| !t.is_finished());
                let has_rules = !inst.fetch_rules.read().await.is_empty();
                let has_blocked = !inst.blocked_resource_types.read().await.is_empty();
                if inst.primary_bidi.is_none()
                    && inst.fetch_tasks.is_empty()
                    && (has_rules || has_blocked)
                {
                    inst.cdp_port.map(|port| {
                        (
                            port,
                            inst.fetch_rules.clone(),
                            inst.blocked_resource_types.clone(),
                        )
                    })
                } else {
                    None
                }
            } else {
                None
            }
        };

        if let Some((port, fetch_rules, blocked_types)) = attach_info {
            if let Ok(tabs) = avk_cdp::list_page_tabs(port).await {
                let mut spawned = Vec::new();
                for tab in tabs {
                    if let Some(ws) = tab.ws_url {
                        if let Ok(handle) = avk_cdp::spawn_cdp_fetch_interceptor_live_v2(
                            ws,
                            fetch_rules.clone(),
                            blocked_types.clone(),
                        )
                        .await
                        {
                            spawned.push(handle);
                        }
                    }
                }
                if !spawned.is_empty() {
                    let mut live = self.live.lock().await;
                    if let Some(inst) = live.get_mut(avatar_id) {
                        inst.fetch_tasks.extend(spawned);
                    } else {
                        for h in spawned {
                            h.abort();
                        }
                    }
                }
            }
        }
    }

    async fn sync_live_fetch_rules(&self, avatar_id: &str, rules: Vec<RewriteRule>) {
        {
            let live = self.live.lock().await;
            if let Some(inst) = live.get(avatar_id) {
                *inst.fetch_rules.write().await = rules;
            }
        }
        self.ensure_live_fetch_interceptors_attached(avatar_id)
            .await;
    }

    pub async fn update_rewrite_rules(
        &self,
        avatar_id: &str,
        rules: Vec<RewriteRule>,
    ) -> Result<()> {
        let mut p = self.store.get_avatar(avatar_id)?;
        p.network.rewrite_rules = rules.clone();
        if !rules.is_empty() {
            p.network.use_local_proxy = true;
        }
        self.store.upsert_avatar(p)?;
        if let Some(inst) = self.live.lock().await.get(avatar_id) {
            if let Some(ref px) = inst.proxy {
                px.set_rules(rules.clone()).await;
            }
        }
        self.sync_live_fetch_rules(avatar_id, rules).await;
        Ok(())
    }

    pub async fn proxy_traffic(&self, avatar_id: &str, limit: usize) -> Result<Vec<TrafficEntry>> {
        let live = self.live.lock().await;
        let inst = live
            .get(avatar_id)
            .ok_or_else(|| AvkError::NotFound(format!("avatar {avatar_id} not running")))?;
        if let Some(ref px) = inst.proxy {
            Ok(px.recent_traffic(limit).await)
        } else {
            Ok(Vec::new())
        }
    }

    // ─── Semantic Freeze / Thaw & Process Suspend/Resume & Geek Memory ──────

    pub async fn freeze_snapshot(
        &self,
        avatar_id: &str,
        name: &str,
        include_files: bool,
        notes: &str,
    ) -> Result<SnapshotMeta> {
        let profile = self.store.get_avatar(avatar_id)?;
        let semantic = match self.resolve_control_backend(avatar_id).await {
            Ok(ControlBackend::Bidi(bidi)) => {
                bidi.capture_semantic_state().await.unwrap_or_default()
            }
            Ok(ControlBackend::Cdp(port)) => {
                avk_cdp::capture_semantic_state(port).await.unwrap_or_default()
            }
            Err(_) => SemanticState::default(),
        };
        let meta = write_snapshot(
            self.store.snapshots_root(),
            &profile,
            name,
            &semantic,
            include_files,
            notes,
        )?;
        self.store.save_snapshot_meta(&meta)?;
        let _ = self.store.append_journal(
            "snapshot_freeze",
            Some(avatar_id),
            &format!("冻结快照「{}」(tabs={}, cookies={})", meta.name, meta.tab_count, meta.cookie_count),
            &meta.id,
        );
        Ok(meta)
    }

    pub async fn restore_snapshot(&self, snap_id: &str) -> Result<Value> {
        let meta = self.store.get_snapshot_meta(snap_id)?;
        let (saved_profile, semantic) = load_snapshot_state(&meta)?;
        let current = self.store.get_avatar(&meta.avatar_id)?;
        let mut restored_files = 0usize;
        if meta.includes_profile_files {
            // Only restore home files cleanly if stopped
            let is_running = self.live.lock().await.contains_key(&meta.avatar_id);
            if !is_running {
                restored_files = restore_snapshot_home_files(&meta, Path::new(&current.home.data_dir))?;
            }
        }
        // Keep current data_dir but restore editable config components
        let mut updated = saved_profile;
        updated.home.data_dir = current.home.data_dir;
        self.store.upsert_avatar(updated)?;

        let cdp_res = match self.resolve_control_backend(&meta.avatar_id).await {
            Ok(ControlBackend::Bidi(bidi)) => bidi.restore_semantic_state(&semantic).await?,
            Ok(ControlBackend::Cdp(port)) => avk_cdp::restore_semantic_state(port, &semantic).await?,
            Err(_) => json!({ "note": "avatar stopped; config/files restored; launch to apply CDP state" }),
        };
        let _ = self.store.append_journal(
            "snapshot_restore",
            Some(&meta.avatar_id),
            &format!("恢复快照「{}」", meta.name),
            &meta.id,
        );
        Ok(json!({
            "snapshot_id": meta.id,
            "restored_files": restored_files,
            "cdp": cdp_res
        }))
    }

    pub fn delete_snapshot(&self, snap_id: &str) -> Result<()> {
        let meta = self.store.get_snapshot_meta(snap_id)?;
        let dir = Path::new(&meta.snapshot_dir);
        if dir.exists() {
            send_to_recycle_bin(dir)?;
        }
        self.store.delete_snapshot_meta(snap_id)?;
        Ok(())
    }

    pub async fn suspend_avatar(&self, avatar_id: &str) -> Result<usize> {
        let mut live = self.live.lock().await;
        let inst = live
            .get_mut(avatar_id)
            .ok_or_else(|| AvkError::NotFound(format!("avatar {avatar_id} not running")))?;
        let n = suspend_process_tree(inst.process.pid)?;
        inst.suspended = true;
        Ok(n)
    }

    pub async fn resume_avatar(&self, avatar_id: &str) -> Result<usize> {
        let mut live = self.live.lock().await;
        let inst = live
            .get_mut(avatar_id)
            .ok_or_else(|| AvkError::NotFound(format!("avatar {avatar_id} not running")))?;
        let n = resume_process_tree(inst.process.pid)?;
        inst.suspended = false;
        Ok(n)
    }

    pub async fn process_tree(&self, avatar_id: &str) -> Result<Vec<ProcessNode>> {
        let pid = self.require_root_pid(avatar_id).await?;
        enumerate_process_tree(pid)
    }

    pub async fn inspect_modules(&self, avatar_id: &str, pid: Option<u32>) -> Result<Vec<ModuleInfo>> {
        let root = self.require_root_pid(avatar_id).await?;
        let target = pid.unwrap_or(root);
        self.assert_pid_in_avatar_tree(root, target)?;
        inspect_process_modules(target)
    }

    pub async fn inspect_memory_map(
        &self,
        avatar_id: &str,
        pid: Option<u32>,
        limit: usize,
    ) -> Result<Vec<MemoryRegionInfo>> {
        let root = self.require_root_pid(avatar_id).await?;
        let target = pid.unwrap_or(root);
        self.assert_pid_in_avatar_tree(root, target)?;
        inspect_memory_regions(target, limit)
    }

    pub async fn read_memory(
        &self,
        avatar_id: &str,
        pid: Option<u32>,
        address: u64,
        size: usize,
    ) -> Result<MemoryPreview> {
        let root = self.require_root_pid(avatar_id).await?;
        let target = pid.unwrap_or(root);
        self.assert_pid_in_avatar_tree(root, target)?;
        read_process_memory_preview(target, address, size)
    }

    fn assert_pid_in_avatar_tree(&self, root_pid: u32, target_pid: u32) -> Result<()> {
        let tree = enumerate_process_tree(root_pid)?;
        if !tree.iter().any(|n| n.pid == target_pid) {
            return Err(AvkError::SecurityBlocked(format!(
                "PID {target_pid} is outside managed avatar tree {root_pid}"
            )));
        }
        Ok(())
    }

    pub async fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        let pids: Vec<u32> = self
            .live
            .lock()
            .await
            .values()
            .map(|i| i.process.pid)
            .collect();
        list_tree_windows(&pids)
    }

    pub async fn arrange_avatar_windows(
        &self,
        avatar_ids: Option<Vec<String>>,
        mode: WindowArrangeMode,
    ) -> Result<usize> {
        let live = self.live.lock().await;
        let pids: Vec<u32> = match avatar_ids {
            Some(ids) if !ids.is_empty() => ids
                .iter()
                .filter_map(|id| live.get(id).map(|i| i.process.pid))
                .collect(),
            _ => live.values().map(|i| i.process.pid).collect(),
        };
        arrange_windows(&pids, mode)
    }

    // ─── Fajuan Export / Import ─────────────────────────────────────────────

    pub async fn export_pack(
        &self,
        avatar_id: &str,
        components: Vec<ComponentKind>,
        include_home_files: bool,
        password: Option<String>,
        out_path: &str,
    ) -> Result<FajuanManifest> {
        let profile = self.store.get_avatar(avatar_id)?;
        let semantic = match self.resolve_control_backend(avatar_id).await {
            Ok(ControlBackend::Bidi(bidi)) => bidi.capture_semantic_state().await.ok(),
            Ok(ControlBackend::Cdp(port)) => avk_cdp::capture_semantic_state(port).await.ok(),
            Err(_) => None,
        };
        let comps = if components.is_empty() {
            vec![
                ComponentKind::Kernel,
                ComponentKind::Home,
                ComponentKind::Network,
                ComponentKind::Identity,
                ComponentKind::Extensions,
                ComponentKind::Window,
                ComponentKind::Access,
                ComponentKind::Cookies,
            ]
        } else {
            components
        };
        export_fajuan(
            &profile,
            semantic,
            &comps,
            include_home_files,
            password.as_deref(),
            Path::new(out_path),
        )
    }

    pub async fn import_pack(
        &self,
        pack_path: &str,
        password: Option<String>,
        into_avatar_id: Option<String>,
    ) -> Result<Value> {
        let target_dir = if let Some(ref aid) = into_avatar_id {
            PathBuf::from(self.store.get_avatar(aid)?.home.data_dir)
        } else {
            let new_id = uuid::Uuid::new_v4().to_string();
            self.store.default_avatar_data_dir(&new_id)
        };
        let (manifest, bundle, extracted) =
            import_fajuan(Path::new(pack_path), password.as_deref(), Some(&target_dir))?;

        let saved = if let Some(aid) = into_avatar_id {
            let mut existing = self.store.get_avatar(&aid)?;
            transplant_components(&mut existing, &bundle.profile, &bundle.components);
            self.store.upsert_avatar(existing)?
        } else {
            let mut created = bundle.profile;
            created.id = uuid::Uuid::new_v4().to_string();
            created.home.data_dir = target_dir.to_string_lossy().to_string();
            created.access.cdp_port = 0;
            self.store.upsert_avatar(created)?
        };

        Ok(json!({
            "avatar": saved,
            "manifest": manifest,
            "extracted_files": extracted,
            "has_semantic_cookies": bundle.semantic_state.as_ref().map(|s| s.cookies.len()).unwrap_or(0)
        }))
    }

    // ─── Protocol & Link Dispatcher ─────────────────────────────────────────

    pub async fn dispatch_url(&self, url: &str, force_avatar_id: Option<&str>) -> Result<Value> {
        let routes = self.store.list_protocol_routes()?;
        let matched = resolve_protocol_route(url, &routes).cloned();

        let target_id = if let Some(forced) = force_avatar_id {
            Some(forced.to_string())
        } else if let Some(ref r) = matched {
            if r.action == "ask" {
                let pending_id = uuid::Uuid::new_v4().to_string();
                let rec = PendingLinkRecord {
                    id: pending_id.clone(),
                    url: url.to_string(),
                    matched_rule_name: r.name.clone(),
                    created_at: Utc::now(),
                };
                self.store.enqueue_pending_link(&rec)?;
                let candidates = self.store.list_avatars()?;
                return Ok(json!({
                    "action": "ask_chooser",
                    "pending_id": pending_id,
                    "url": url,
                    "matched_rule": r,
                    "candidates": candidates.iter().map(|a| json!({"id": a.id, "name": a.name, "dojo": a.dojo, "kernel": a.kernel.kind})).collect::<Vec<_>>()
                }));
            }
            r.target_avatar_id.clone()
        } else {
            None
        };

        let Some(aid) = target_id else {
            return Ok(json!({
                "action": "unmatched",
                "url": url,
                "hint": "请在协议路由器中配置规则或指定目标化身 ID"
            }));
        };

        let is_running = {
            let mut live = self.live.lock().await;
            if let Some(inst) = live.get_mut(&aid) {
                if inst.process.is_alive() {
                    true
                } else {
                    live.remove(&aid);
                    false
                }
            } else {
                false
            }
        };
        if !is_running {
            let state = self
                .launch_avatar_with_urls(&aid, Some(vec![url.to_string()]))
                .await?;
            return Ok(json!({
                "action": "launched_and_opened",
                "avatar_id": aid,
                "url": url,
                "state": state
            }));
        }

        // Running: prefer CDP open_tab; fallback to spawning secondary URL invocation
        if let Ok(tab) = self.open_tab(&aid, url).await {
            let _ = self
                .arrange_avatar_windows(Some(vec![aid.clone()]), WindowArrangeMode::Focus)
                .await;
            return Ok(json!({
                "action": "opened_in_running_tab",
                "avatar_id": aid,
                "url": url,
                "tab": tab
            }));
        }

        // Fallback for non-CDP clients (e.g. WebKit/Custom or Firefox/Gecko):
        // build proper per-engine profile args and apply isolated env_overrides (LOCALAPPDATA/APPDATA/TEMP/TMP).
        let local_proxy_port = self
            .live
            .lock()
            .await
            .get(&aid)
            .and_then(|inst| inst.proxy.as_ref().map(|p| p.port));
        let profile = self.store.get_avatar(&aid)?;
        let exe = self.resolve_executable(&profile)?;
        let spec = build_launch_spec(&profile, exe, None, local_proxy_port)?;
        let forward_args = build_non_cdp_forward_args(&profile, &spec.data_dir, url);
        let mut cmd = std::process::Command::new(&spec.executable);
        cmd.args(&forward_args);
        for (k, v) in &spec.env_overrides {
            cmd.env(k, v);
        }
        cmd.spawn().map_err(|e| {
            AvkError::Runtime(format!(
                "failed to forward URL to running client '{}': {e}",
                spec.executable.display()
            ))
        })?;
        Ok(json!({
            "action": "forwarded_to_running_client",
            "avatar_id": aid,
            "url": url
        }))
    }

    pub async fn list_pending_links(&self) -> Result<Vec<PendingLinkRecord>> {
        self.store.list_pending_links()
    }

    pub async fn resolve_pending_link(
        &self,
        pending_id: &str,
        avatar_id: Option<&str>,
        remember_host_rule: bool,
        dismiss: bool,
    ) -> Result<Value> {
        let item = self
            .store
            .take_pending_link(pending_id)?
            .ok_or_else(|| AvkError::NotFound(format!("pending link {pending_id}")))?;

        if dismiss {
            return Ok(json!({
                "action": "dismissed",
                "pending_id": item.id,
                "url": item.url
            }));
        }

        let aid = avatar_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AvkError::InvalidArg("avatar_id is required unless dismiss=true".into())
            })?;

        let mut remembered_rule: Option<ProtocolRouteRule> = None;
        if remember_host_rule {
            let (scheme, rest) = item.url.split_once("://").unwrap_or(("https", &item.url));
            let host_port = rest.split('/').next().unwrap_or(rest);
            let host = host_port.split(':').next().unwrap_or(host_port);
            let host_pattern = if host.trim().is_empty() {
                "*".to_string()
            } else {
                host.to_string()
            };
            let mut rule = ProtocolRouteRule::default();
            rule.name = format!("记住主机规则: {scheme}://{host_pattern}");
            rule.enabled = true;
            rule.priority = 5;
            rule.scheme = scheme.to_string();
            rule.host_pattern = host_pattern;
            rule.path_pattern = "*".to_string();
            rule.action = "avatar".to_string();
            rule.target_avatar_id = Some(aid.to_string());
            rule.auto_launch = true;
            remembered_rule = Some(self.store.upsert_protocol_route(rule)?);
        }

        let dispatch_res = self.dispatch_url(&item.url, Some(aid)).await?;
        let mut out = match dispatch_res {
            Value::Object(m) => m,
            other => {
                let mut m = serde_json::Map::new();
                m.insert("dispatch".into(), other);
                m
            }
        };
        out.insert("pending_id".into(), json!(item.id));
        if let Some(rule) = remembered_rule {
            out.insert("remembered_rule".into(), serde_json::to_value(rule)?);
        }
        Ok(Value::Object(out))
    }

    pub fn protocol_register(&self, scheme: &str, cli_path: &Path) -> Result<ProtocolRegistrationStatus> {
        register_hkcu_dispatcher(scheme, cli_path)
    }

    pub fn protocol_unregister(&self, scheme: &str) -> Result<()> {
        unregister_hkcu_dispatcher(scheme)
    }

    pub fn protocol_status(&self, scheme: &str) -> ProtocolRegistrationStatus {
        protocol_handler_status(scheme)
    }

    pub fn inspect_external_profile(&self, dir: &str) -> Result<ProfileInspection> {
        inspect_profile_dir(Path::new(dir))
    }

    pub fn discover_external_profiles(&self) -> Vec<DiscoveredBrowserProfile> {
        discover_browser_profiles()
    }

    pub fn list_recipes(&self) -> Result<Vec<AdapterRecipe>> {
        self.store.list_all_recipes()
    }

    pub fn upsert_recipe(&self, recipe: AdapterRecipe) -> Result<AdapterRecipe> {
        let saved = self.store.upsert_custom_recipe(recipe)?;
        let _ = self.store.append_journal(
            "recipe_upsert",
            None,
            &format!("保存自定义接管配方「{}」", saved.name),
            &saved.id,
        );
        Ok(saved)
    }

    pub fn delete_recipe(&self, id: &str) -> Result<()> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Err(AvkError::InvalidArg("recipe id must not be empty".into()));
        }
        self.store.delete_custom_recipe(trimmed)?;
        let _ = self.store.append_journal(
            "recipe_delete",
            None,
            &format!("移除自定义接管配方 {}", trimmed),
            trimmed,
        );
        Ok(())
    }

    pub fn mobile_ua_presets(&self) -> Vec<MobileUaPreset> {
        mobile_ua_presets()
    }

    pub fn probe_browser_binary(&self, path: &str) -> Result<BrowserBinaryProbe> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err(AvkError::InvalidArg("path must not be empty".into()));
        }
        let custom = self.store.list_custom_recipes()?;
        probe_browser_binary(Path::new(trimmed), &custom)
    }

    /// Safe, self-contained ~4-second isolated temp-dir live browser takeover probe.
    ///
    /// Validates executable existence and Anti-Cheat/system blocklist, launches inside an
    /// ephemeral temp directory + Windows Job Object (never touching real user profiles),
    /// polls loopback CDP `/json/version` up to 3.5s, verifies UA override, always terminates
    /// the Job Object and recycles the temporary directory on exit.
    pub async fn live_probe_browser(
        &self,
        executable_path: &str,
        isolate_env_dirs: Option<bool>,
    ) -> Result<Value> {
        let trimmed = executable_path.trim();
        if trimmed.is_empty() {
            return Err(AvkError::InvalidArg(
                "executable_path must not be empty".into(),
            ));
        }
        let exe_path = PathBuf::from(trimmed);
        if !exe_path.is_file() {
            return Err(AvkError::NotFound(format!(
                "browser executable not found: {}",
                exe_path.display()
            )));
        }
        let exe_name = exe_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if is_anticheat_or_protected(exe_name) {
            return Err(AvkError::SecurityBlocked(format!(
                "Safety Guard blocked live probe on protected or anti-cheat binary: {exe_name}"
            )));
        }

        let static_probe = self.probe_browser_binary(trimmed).ok();
        let engine_family = static_probe
            .as_ref()
            .map(|p| p.engine_family.as_str())
            .unwrap_or("chromium");
        let kernel_kind = static_probe
            .as_ref()
            .map(|p| p.synthesized_recipe.kernel_kind)
            .unwrap_or(KernelKind::ExternalChromium);
        let effective_isolate_env = isolate_env_dirs.unwrap_or_else(|| {
            static_probe
                .as_ref()
                .map(|p| p.recommend_env_isolation)
                .unwrap_or(false)
        });

        let start = std::time::Instant::now();
        let probe_root = std::env::temp_dir().join(format!(
            "avk-live-probe-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ud_dir = probe_root.join("ud");
        let dl_dir = probe_root.join("dl");
        std::fs::create_dir_all(&ud_dir)?;
        std::fs::create_dir_all(&dl_dir)?;

        let mut env_overrides = BTreeMap::new();
        if effective_isolate_env {
            let env_root = probe_root.join("env");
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

        const PROBE_UA: &str = "AvalokiteProbe/0.0.2";
        let (cdp_port, args) = match engine_family {
            "gecko" => (
                None,
                vec![
                    "-no-remote".to_string(),
                    "-profile".to_string(),
                    ud_dir.to_string_lossy().to_string(),
                    "-headless".to_string(),
                    "about:blank".to_string(),
                ],
            ),
            "webkit" => (None, vec!["about:blank".to_string()]),
            _ => {
                let port = allocate_ephemeral_port()?;
                (
                    Some(port),
                    vec![
                        "--headless=new".to_string(),
                        format!("--user-data-dir={}", ud_dir.to_string_lossy()),
                        format!("--remote-debugging-port={port}"),
                        "--remote-debugging-address=127.0.0.1".to_string(),
                        "--remote-allow-origins=*".to_string(),
                        format!("--user-agent={PROBE_UA}"),
                        "--no-first-run".to_string(),
                        "--no-default-browser-check".to_string(),
                        "about:blank".to_string(),
                    ],
                )
            }
        };

        let spec = LaunchSpec {
            avatar_id: format!("live-probe-{}", uuid::Uuid::new_v4().simple()),
            kernel_kind,
            executable: exe_path.clone(),
            args,
            env_overrides,
            data_dir: ud_dir.clone(),
            downloads_dir: dl_dir,
            cdp_port,
            local_proxy_port: None,
            window_mode: WindowMode::Headless,
            possession_tier: PossessionTier::Tier3Baseline,
            memory_limit_mb: None,
            preload_scripts: Vec::new(),
        };

        let spawn_res = spawn_managed_browser(&spec, None);
        let mut managed = match spawn_res {
            Ok(m) => m,
            Err(e) => {
                let _ = send_to_recycle_bin(&probe_root);
                return Ok(json!({
                    "executable_path": trimmed,
                    "launched": false,
                    "cdp_available": false,
                    "cdp_browser": Value::Null,
                    "ua_override_ok": false,
                    "duration_ms": start.elapsed().as_millis() as u64,
                    "note": format!("进程启动失败: {e}")
                }));
            }
        };

        let mut cdp_available = false;
        let mut cdp_browser: Option<String> = None;
        let mut ua_override_ok = false;

        if let Some(port) = cdp_port {
            let deadline = tokio::time::Instant::now() + Duration::from_millis(3500);
            while tokio::time::Instant::now() < deadline {
                if let Ok(ver) = avk_cdp::get_version(port).await {
                    cdp_available = true;
                    cdp_browser = ver.browser.clone();
                    if ver
                        .user_agent
                        .as_deref()
                        .map(|u| u.contains(PROBE_UA))
                        .unwrap_or(false)
                    {
                        ua_override_ok = true;
                    } else if let Ok(Ok(sess)) = tokio::time::timeout(
                        Duration::from_millis(500),
                        CdpSession::connect_first_page(port),
                    )
                    .await
                    {
                        if let Ok(Ok(val)) = tokio::time::timeout(
                            Duration::from_millis(400),
                            sess.eval_js("navigator.userAgent"),
                        )
                        .await
                        {
                            if val
                                .as_str()
                                .map(|u| u.contains(PROBE_UA))
                                .unwrap_or(false)
                            {
                                ua_override_ok = true;
                            }
                        }
                    }
                    break;
                }
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
        } else {
            tokio::time::sleep(Duration::from_millis(600)).await;
        }

        let stayed_alive = cdp_available
            || managed.is_alive()
            || !enumerate_process_tree(managed.pid)
                .unwrap_or_default()
                .is_empty();

        managed.terminate();
        drop(managed);

        tokio::time::sleep(Duration::from_millis(150)).await;
        if probe_root.exists() {
            if send_to_recycle_bin(&probe_root).is_err() && probe_root.exists() {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let _ = send_to_recycle_bin(&probe_root);
            }
        }

        let duration_ms = start.elapsed().as_millis() as u64;
        let note = if cdp_available {
            format!(
                "安全隔离临时目录实测通过（env_isolated={effective_isolate_env}, browser={}），CDP /json/version 已连通（ua_override_ok={ua_override_ok}），已自动回收临时进程与目录。",
                cdp_browser.as_deref().unwrap_or("unknown")
            )
        } else if stayed_alive && engine_family == "gecko" {
            format!(
                "Gecko 进程在隔离目录启动存活（env_isolated={effective_isolate_env}）；Firefox 系不支持 CDP，将通过 user.js 注入代理与 UA。"
            )
        } else if stayed_alive && engine_family == "webkit" {
            format!(
                "WebKit 进程在隔离目录启动存活（env_isolated={effective_isolate_env}）；Windows WebKit 构建不支持 CDP。"
            )
        } else if stayed_alive {
            format!(
                "浏览器进程已隔离启动存活（env_isolated={effective_isolate_env}），但在 3.5 秒内未开放 CDP 调试口；推荐开启本地微代理保障网络层 UA/响应改写。"
            )
        } else {
            format!(
                "进程启动后提前退出且未开放 CDP 调试口（env_isolated={effective_isolate_env}）；可能存在单实例锁或需要自定义命令行参数。"
            )
        };

        Ok(json!({
            "executable_path": trimmed,
            "launched": stayed_alive,
            "cdp_available": cdp_available,
            "cdp_browser": cdp_browser,
            "ua_override_ok": ua_override_ok,
            "duration_ms": duration_ms,
            "note": note
        }))
    }

    pub fn presets(&self) -> Vec<avk_core::presets::PresetDefinition> {
        list_official_presets()
    }

    // ─── Bookmarks, History, Extensions, Cookies Netscape I/O ───────────────

    pub fn list_bookmarks(&self, avatar_id: &str) -> Result<Vec<BookmarkItem>> {
        let profile = self.store.get_avatar(avatar_id)?;
        read_bookmarks(Path::new(&profile.home.data_dir))
    }

    pub fn add_bookmark_item(
        &self,
        avatar_id: &str,
        folder: &str,
        name: &str,
        url: &str,
    ) -> Result<BookmarkItem> {
        let profile = self.store.get_avatar(avatar_id)?;
        add_bookmark(Path::new(&profile.home.data_dir), folder, name, url)
    }

    pub fn delete_bookmark_item(&self, avatar_id: &str, url: &str) -> Result<usize> {
        let profile = self.store.get_avatar(avatar_id)?;
        delete_bookmark_by_url(Path::new(&profile.home.data_dir), url)
    }

    pub fn merge_bookmarks(&self, avatar_id: &str, source_dir: &str) -> Result<BookmarkMergeResult> {
        let profile = self.store.get_avatar(avatar_id)?;
        merge_bookmarks_from(Path::new(&profile.home.data_dir), Path::new(source_dir))
    }

    pub fn export_bookmarks_html(&self, avatar_id: &str) -> Result<(String, usize)> {
        let items = self.list_bookmarks(avatar_id)?;
        let count = items.len();
        let html = export_bookmarks_netscape_html(&items);
        Ok((html, count))
    }

    pub fn import_bookmarks_html(&self, avatar_id: &str, html: &str) -> Result<BookmarkMergeResult> {
        let profile = self.store.get_avatar(avatar_id)?;
        let data_dir = Path::new(&profile.home.data_dir);
        let parsed = import_bookmarks_netscape_html(html);
        let existing = read_bookmarks(data_dir)?;
        let mut seen: HashSet<String> = existing.into_iter().map(|b| b.url).collect();
        let mut added = 0usize;
        let mut skipped = 0usize;
        for item in parsed {
            if seen.insert(item.url.clone()) {
                add_bookmark(data_dir, &item.folder, &item.name, &item.url)?;
                added += 1;
            } else {
                skipped += 1;
            }
        }
        Ok(BookmarkMergeResult { added, skipped })
    }

    pub fn list_history(
        &self,
        avatar_id: &str,
        query: Option<&str>,
        limit: usize,
    ) -> Result<HistoryQueryResult> {
        let profile = self.store.get_avatar(avatar_id)?;
        read_history(Path::new(&profile.home.data_dir), query, limit)
    }

    pub fn list_extensions(&self, avatar_id: &str) -> Result<Vec<ExtensionManifestInfo>> {
        let profile = self.store.get_avatar(avatar_id)?;
        Ok(inspect_avatar_extensions(&profile))
    }

    pub fn inspect_extension(&self, dir: &str) -> ExtensionManifestInfo {
        inspect_extension_dir(Path::new(dir))
    }

    pub fn install_extension_archive(
        &self,
        avatar_id: &str,
        archive_path: &str,
    ) -> Result<(ExtensionManifestInfo, Vec<String>)> {
        let trimmed = archive_path.trim();
        if trimmed.is_empty() {
            return Err(AvkError::InvalidArg("archive_path must not be empty".into()));
        }
        let mut profile = self.store.get_avatar(avatar_id)?;
        if profile.home.data_dir.trim().is_empty() {
            return Err(AvkError::InvalidArg(
                "avatar home.data_dir must not be empty".into(),
            ));
        }
        let dest_root = Path::new(&profile.home.data_dir).join("avk_extensions");
        let info = avk_core::extensions::install_extension_archive(Path::new(trimmed), &dest_root)?;
        let canonical_new =
            std::fs::canonicalize(&info.dir).unwrap_or_else(|_| PathBuf::from(&info.dir));
        let already_registered = profile.extensions.extension_dirs.iter().any(|existing| {
            let existing_canon =
                std::fs::canonicalize(existing).unwrap_or_else(|_| PathBuf::from(existing));
            existing_canon == canonical_new || existing.eq_ignore_ascii_case(&info.dir)
        });
        if !already_registered {
            profile.extensions.extension_dirs.push(info.dir.clone());
        }
        let saved = self.store.upsert_avatar(profile)?;
        let _ = self.store.append_journal(
            "extension_install_archive",
            Some(avatar_id),
            &format!("安装扩展归档「{}」v{}", info.name, info.version),
            &info.dir,
        );
        Ok((info, saved.extensions.extension_dirs))
    }

    pub async fn export_cookies_netscape(&self, avatar_id: &str) -> Result<(String, usize)> {
        let cookies = self.get_cookies(avatar_id).await?;
        let count = cookies.len();
        let text = format_netscape_cookies(&cookies);
        Ok((text, count))
    }

    pub async fn import_cookies_netscape(&self, avatar_id: &str, text: &str) -> Result<(usize, usize)> {
        let cookies = parse_netscape_cookies(text);
        let parsed = cookies.len();
        let injected = if parsed == 0 {
            0
        } else {
            self.set_cookies(avatar_id, cookies).await?
        };
        Ok((parsed, injected))
    }

    // ─── Component Library (积木库) ─────────────────────────────────────────

    pub async fn apply_library_template(
        &self,
        avatar_id: &str,
        template_id: &str,
    ) -> Result<AvatarProfile> {
        let all = self.store.list_component_templates(None)?;
        let tpl = all
            .into_iter()
            .find(|t| t.id == template_id)
            .ok_or_else(|| AvkError::NotFound(format!("component template {template_id}")))?;
        let mut profile = self.store.get_avatar(avatar_id)?;
        apply_component_template(&mut profile, &tpl)?;
        if tpl.kind == "rewrite" && !profile.network.rewrite_rules.is_empty() {
            profile.network.use_local_proxy = true;
        }
        let saved = self.store.upsert_avatar(profile)?;

        if let Some(inst) = self.live.lock().await.get(avatar_id) {
            if tpl.kind == "network" {
                *inst.blocked_resource_types.write().await =
                    saved.network.blocked_resource_types.clone();
            }
            if let Some(ref px) = inst.proxy {
                if tpl.kind == "network" {
                    px.update_config(ProxyConfig {
                        upstream_url: saved.network.proxy_url.clone(),
                        seclusion_offline: saved.network.seclusion_offline,
                        rewrite_rules: saved.network.rewrite_rules.clone(),
                        block_private_networks: saved.network.block_private_networks,
                        blocked_cidrs: saved.network.blocked_cidrs.clone(),
                        inpage_devtools_js: if saved.extensions.inpage_devtools
                            && inst.primary_cdp.is_none()
                            && inst.primary_bidi.is_none()
                        {
                            Some(avk_core::identity_js::build_inpage_devtools_js(
                                &saved.name,
                                saved.network.proxy_url.as_deref().unwrap_or("direct"),
                                saved.identity.user_agent.as_deref().unwrap_or("default"),
                            ))
                        } else {
                            None
                        },
                        easylist_enabled: saved.network.easylist_enabled,
                        easylist_rules: saved.network.easylist_rules.clone(),
                        host_rate_limit_ms: saved.network.host_rate_limit_ms,
                        host_rate_limit_burst: saved.network.host_rate_limit_burst,
                    })
                    .await;
                    px.set_host_overrides(saved.network.host_overrides.clone())
                        .await;
                    px.set_blocked_hosts(saved.network.blocked_hosts.clone())
                        .await;
                    px.set_latency_ms(saved.network.latency_ms).await;
                } else if tpl.kind == "rewrite" {
                    px.set_rules(saved.network.rewrite_rules.clone()).await;
                }
            }
        }
        if tpl.kind == "rewrite" || tpl.kind == "network" {
            self.sync_live_fetch_rules(avatar_id, saved.network.rewrite_rules.clone())
                .await;
        }

        let _ = self.store.append_journal(
            "library_apply",
            Some(avatar_id),
            &format!("应用积木模板「{}」({})", tpl.name, tpl.kind),
            template_id,
        );
        Ok(saved)
    }

    // ─── One-Click Playwright Kernel Installer ──────────────────────────────

    pub async fn start_kernel_install(
        &self,
        target: &str,
        proxy_url: Option<String>,
    ) -> Result<Value> {
        let normalized = target.trim().to_ascii_lowercase();
        if !matches!(
            normalized.as_str(),
            "chromium" | "firefox" | "webkit" | "all"
        ) {
            return Err(AvkError::InvalidArg(format!(
                "invalid kernel install target '{target}' (expected: chromium|firefox|webkit|all)"
            )));
        }

        let _ = std::fs::create_dir_all(&self.kernels_dir);
        let (program, args, display_cmd) = resolve_playwright_cli(&normalized);
        let task_id = uuid::Uuid::new_v4().to_string();
        let clean_proxy = proxy_url
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let task = KernelInstallTask {
            task_id: task_id.clone(),
            target: normalized.clone(),
            status: "running".to_string(),
            command: display_cmd.clone(),
            proxy_url: clean_proxy.clone(),
            started_at: Utc::now(),
            finished_at: None,
            exit_code: None,
            log_tail: String::new(),
        };

        {
            let mut tasks = self.install_tasks.lock().await;
            if tasks.len() >= 32 {
                tasks.remove(0);
            }
            tasks.push(task);
        }

        let tasks_ref = self.install_tasks.clone();
        let kernels_dir = self.kernels_dir.clone();
        let tid_bg = task_id.clone();

        tokio::spawn(async move {
            let mut cmd = tokio::process::Command::new(&program);
            cmd.args(&args)
                .env("PLAYWRIGHT_BROWSERS_PATH", &kernels_dir)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            if let Some(ref px) = clean_proxy {
                cmd.env("HTTPS_PROXY", px)
                    .env("HTTP_PROXY", px)
                    .env("https_proxy", px)
                    .env("http_proxy", px);
            }

            #[cfg(windows)]
            {
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => {
                    let mut guard = tasks_ref.lock().await;
                    if let Some(t) = guard.iter_mut().find(|t| t.task_id == tid_bg) {
                        t.status = "failed".into();
                        t.finished_at = Some(Utc::now());
                        append_log_tail(
                            &mut t.log_tail,
                            format!("failed to start installer ({program}): {e}\n").as_bytes(),
                        );
                    }
                    return;
                }
            };

            let stdout = child.stdout.take();
            let stderr = child.stderr.take();

            let out_tasks = tasks_ref.clone();
            let out_tid = tid_bg.clone();
            let out_reader = tokio::spawn(async move {
                if let Some(mut r) = stdout {
                    let mut buf = [0u8; 2048];
                    while let Ok(n) = r.read(&mut buf).await {
                        if n == 0 {
                            break;
                        }
                        let mut guard = out_tasks.lock().await;
                        if let Some(t) = guard.iter_mut().find(|t| t.task_id == out_tid) {
                            append_log_tail(&mut t.log_tail, &buf[..n]);
                        }
                    }
                }
            });

            let err_tasks = tasks_ref.clone();
            let err_tid = tid_bg.clone();
            let err_reader = tokio::spawn(async move {
                if let Some(mut r) = stderr {
                    let mut buf = [0u8; 2048];
                    while let Ok(n) = r.read(&mut buf).await {
                        if n == 0 {
                            break;
                        }
                        let mut guard = err_tasks.lock().await;
                        if let Some(t) = guard.iter_mut().find(|t| t.task_id == err_tid) {
                            append_log_tail(&mut t.log_tail, &buf[..n]);
                        }
                    }
                }
            });

            let status_res = child.wait().await;
            let _ = out_reader.await;
            let _ = err_reader.await;

            let mut guard = tasks_ref.lock().await;
            if let Some(t) = guard.iter_mut().find(|t| t.task_id == tid_bg) {
                t.finished_at = Some(Utc::now());
                match status_res {
                    Ok(st) => {
                        t.exit_code = st.code();
                        t.status = if st.success() {
                            "succeeded".into()
                        } else {
                            "failed".into()
                        };
                    }
                    Err(e) => {
                        t.status = "failed".into();
                        append_log_tail(
                            &mut t.log_tail,
                            format!("\nwait error: {e}\n").as_bytes(),
                        );
                    }
                }
            }
        });

        Ok(json!({
            "task_id": task_id,
            "status": "running",
            "target": normalized,
            "command": display_cmd
        }))
    }

    pub async fn kernel_install_status(&self, task_id: Option<&str>) -> Vec<KernelInstallTask> {
        let guard = self.install_tasks.lock().await;
        match task_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(tid) => guard
                .iter()
                .filter(|t| t.task_id == tid)
                .cloned()
                .collect(),
            None => guard.iter().rev().cloned().collect(),
        }
    }

    // ─── Identity Verification & AI-Agent Structured DOM / Ref Action ───────

    pub async fn verify_avatar_identity(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
    ) -> Result<IdentityVerificationReport> {
        let profile = self.store.get_avatar(avatar_id)?;
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        avk_cdp::verify_identity(&sess, &profile.identity).await
    }

    pub async fn agent_dom_snapshot(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        max_nodes: usize,
    ) -> Result<DomPageSnapshot> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        avk_cdp::capture_dom_snapshot(&sess, max_nodes).await
    }

    pub async fn agent_act(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        target: &str,
        action: &str,
        text: Option<&str>,
    ) -> Result<Value> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        avk_cdp::agent_act_by_ref(&sess, target, action, text).await
    }

    // ─── Snapshot Diff & Hot Freeze / Hot Thaw & Guarded Memory Search ──────

    pub fn diff_snapshots_by_id(&self, snapshot_a: &str, snapshot_b: &str) -> Result<SnapshotDiff> {
        let meta_a = self.store.get_snapshot_meta(snapshot_a)?;
        let meta_b = self.store.get_snapshot_meta(snapshot_b)?;
        diff_snapshots(&meta_a, &meta_b)
    }

    pub async fn hot_freeze_avatar(
        &self,
        avatar_id: &str,
        name: &str,
        include_files: bool,
    ) -> Result<Value> {
        // Capture full semantic state FIRST while the browser is responsive,
        // THEN suspend the OS process tree to drop CPU to zero.
        let snapshot = self
            .freeze_snapshot(avatar_id, name, include_files, "hot_freeze")
            .await?;
        let suspended_processes = self.suspend_avatar(avatar_id).await?;
        let _ = self.store.append_journal(
            "snapshot_hot_freeze",
            Some(avatar_id),
            &format!(
                "热冻结化身「{}」(suspended={}, snap={})",
                snapshot.name, suspended_processes, snapshot.id
            ),
            &snapshot.id,
        );
        Ok(json!({
            "snapshot": snapshot,
            "suspended_processes": suspended_processes
        }))
    }

    pub async fn hot_thaw_avatar(
        &self,
        avatar_id: &str,
        snapshot_id: Option<&str>,
    ) -> Result<Value> {
        let is_running = self.live.lock().await.contains_key(avatar_id);
        let snap_opt = snapshot_id.map(str::trim).filter(|s| !s.is_empty());

        if !is_running && snap_opt.is_none() {
            return Err(AvkError::NotFound(format!(
                "avatar {avatar_id} is not running and no snapshot_id was provided"
            )));
        }

        let resumed_processes = if is_running {
            self.resume_avatar(avatar_id).await?
        } else {
            0
        };

        let restored = if let Some(sid) = snap_opt {
            if is_running {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            self.restore_snapshot(sid).await?
        } else {
            Value::Null
        };

        let _ = self.store.append_journal(
            "snapshot_hot_thaw",
            Some(avatar_id),
            &format!(
                "热解冻化身 (resumed={}, restored_snap={})",
                resumed_processes,
                snap_opt.unwrap_or("none")
            ),
            snap_opt.unwrap_or(""),
        );

        Ok(json!({
            "resumed_processes": resumed_processes,
            "restored": restored
        }))
    }

    pub async fn search_memory(
        &self,
        avatar_id: &str,
        pid: Option<u32>,
        query: &str,
        hex_mode: bool,
        max_matches: usize,
    ) -> Result<Vec<MemorySearchMatch>> {
        let root = self.require_root_pid(avatar_id).await?;
        let target = pid.unwrap_or(root);
        self.assert_pid_in_avatar_tree(root, target)?;
        search_process_memory(target, query, hex_mode, max_matches)
    }

    // ─── Offline Preferences Surgery, Home Deconstruction & Slice Transplant ─

    pub fn get_prefs(&self, avatar_id: &str) -> Result<ChromiumPrefsSummary> {
        let profile = self.store.get_avatar(avatar_id)?;
        read_chromium_prefs(Path::new(&profile.home.data_dir))
    }

    pub fn get_pref_path(&self, avatar_id: &str, dot_path: &str) -> Result<Option<Value>> {
        let profile = self.store.get_avatar(avatar_id)?;
        read_chromium_pref_path(Path::new(&profile.home.data_dir), dot_path)
    }

    pub fn set_prefs(
        &self,
        avatar_id: &str,
        patch: &ChromiumPrefsPatch,
    ) -> Result<ChromiumPrefsSummary> {
        let profile = self.store.get_avatar(avatar_id)?;
        let summary = patch_chromium_prefs(Path::new(&profile.home.data_dir), patch)?;
        let _ = self.store.append_journal(
            "prefs_set",
            Some(avatar_id),
            &format!("离线修改化身「{}」浏览器偏好设置", profile.name),
            &summary.prefs_path,
        );
        Ok(summary)
    }

    pub fn deconstruct_home(
        &self,
        avatar_id: Option<&str>,
        source_dir: Option<&str>,
    ) -> Result<DeconstructedHome> {
        let path = if let Some(dir) = source_dir.map(str::trim).filter(|s| !s.is_empty()) {
            PathBuf::from(dir)
        } else if let Some(aid) = avatar_id.map(str::trim).filter(|s| !s.is_empty()) {
            let profile = self.store.get_avatar(aid)?;
            PathBuf::from(&profile.home.data_dir)
        } else {
            return Err(AvkError::InvalidArg(
                "either avatar_id or source_dir must be provided".into(),
            ));
        };
        deconstruct_home_dir(&path)
    }

    pub async fn transplant_home(
        &self,
        source_avatar_id: Option<&str>,
        source_dir: Option<&str>,
        target_avatar_id: &str,
        slices: &[HomeSliceKind],
        force: bool,
    ) -> Result<(TransplantReport, Option<String>)> {
        if slices.is_empty() {
            return Err(AvkError::InvalidArg(
                "slices must contain at least one HomeSliceKind".into(),
            ));
        }

        let src_path = if let Some(dir) = source_dir.map(str::trim).filter(|s| !s.is_empty()) {
            PathBuf::from(dir)
        } else if let Some(src_id) = source_avatar_id.map(str::trim).filter(|s| !s.is_empty()) {
            let src_prof = self.store.get_avatar(src_id)?;
            PathBuf::from(&src_prof.home.data_dir)
        } else {
            return Err(AvkError::InvalidArg(
                "either source_avatar_id or source_dir must be provided".into(),
            ));
        };

        let target_prof = self.store.get_avatar(target_avatar_id)?;
        let target_running = {
            let mut live = self.live.lock().await;
            if let Some(inst) = live.get_mut(target_avatar_id) {
                if inst.process.is_alive() {
                    true
                } else {
                    live.remove(target_avatar_id);
                    false
                }
            } else {
                false
            }
        };

        let warning = if target_running {
            if !force {
                return Err(AvkError::Runtime(format!(
                    "target avatar '{target_avatar_id}' is currently running; stop it before transplanting home slices (or pass force=true)"
                )));
            }
            let msg = format!(
                "target avatar '{target_avatar_id}' is running; browser may hold locks or overwrite transplanted slices on exit"
            );
            tracing::warn!("{msg}");
            Some(msg)
        } else {
            None
        };

        let report = transplant_home_slices(&src_path, Path::new(&target_prof.home.data_dir), slices)?;
        let _ = self.store.append_journal(
            "home_transplant",
            Some(target_avatar_id),
            &format!(
                "物理切片移植至「{}」(copied={}, files={})",
                target_prof.name,
                report.copied_slices.len(),
                report.files_copied
            ),
            &report.source_dir,
        );
        Ok((report, warning))
    }

    // ─── Batch Avatar Operations ────────────────────────────────────────────

    pub fn batch_clone_avatar(
        &self,
        source_avatar_id: &str,
        count: usize,
        name_prefix: Option<String>,
        copy_data: bool,
    ) -> Result<Vec<AvatarProfile>> {
        let src = self.store.get_avatar(source_avatar_id)?;
        let n = count.clamp(1, 20);
        let prefix = name_prefix
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{} - 副本", src.name));
        let mut cloned = Vec::with_capacity(n);
        for i in 1..=n {
            let name = format!("{prefix}-{i:02}");
            cloned.push(self.clone_avatar(source_avatar_id, Some(name), copy_data)?);
        }
        let _ = self.store.append_journal(
            "batch_clone",
            Some(source_avatar_id),
            &format!("批量克隆 {n} 具化身 ← 「{}」", src.name),
            &format!("copy_data={copy_data}"),
        );
        Ok(cloned)
    }

    pub async fn batch_launch_avatars(&self, avatar_ids: &[String]) -> Value {
        let mut results = Vec::with_capacity(avatar_ids.len());
        let mut succeeded = 0usize;
        let mut failed = 0usize;
        for id in avatar_ids {
            match self.launch_avatar(id).await {
                Ok(state) => {
                    succeeded += 1;
                    results.push(json!({
                        "id": id,
                        "ok": true,
                        "pid": state.pid,
                        "cdp_port": state.cdp_port,
                        "local_proxy_port": state.local_proxy_port
                    }));
                }
                Err(e) => {
                    failed += 1;
                    results.push(json!({
                        "id": id,
                        "ok": false,
                        "error": e.to_string()
                    }));
                }
            }
        }
        json!({
            "results": results,
            "total": avatar_ids.len(),
            "succeeded": succeeded,
            "failed": failed
        })
    }

    pub async fn batch_stop_avatars(&self, avatar_ids: &[String]) -> Value {
        let mut results = Vec::with_capacity(avatar_ids.len());
        let mut succeeded = 0usize;
        let mut failed = 0usize;
        for id in avatar_ids {
            match self.stop_avatar(id).await {
                Ok(ephemeral_recycled) => {
                    succeeded += 1;
                    results.push(json!({
                        "id": id,
                        "ok": true,
                        "ephemeral_recycled": ephemeral_recycled
                    }));
                }
                Err(e) => {
                    failed += 1;
                    results.push(json!({
                        "id": id,
                        "ok": false,
                        "error": e.to_string()
                    }));
                }
            }
        }
        json!({
            "results": results,
            "total": avatar_ids.len(),
            "succeeded": succeeded,
            "failed": failed
        })
    }

    pub async fn batch_apply_library(&self, avatar_ids: &[String], template_id: &str) -> Value {
        let mut results = Vec::with_capacity(avatar_ids.len());
        let mut succeeded = 0usize;
        let mut failed = 0usize;
        for id in avatar_ids {
            match self.apply_library_template(id, template_id).await {
                Ok(saved) => {
                    succeeded += 1;
                    results.push(json!({
                        "id": id,
                        "ok": true,
                        "name": saved.name
                    }));
                }
                Err(e) => {
                    failed += 1;
                    results.push(json!({
                        "id": id,
                        "ok": false,
                        "error": e.to_string()
                    }));
                }
            }
        }
        json!({
            "template_id": template_id,
            "results": results,
            "total": avatar_ids.len(),
            "succeeded": succeeded,
            "failed": failed
        })
    }

    // ─── Live Cache Storage, IndexedDB, HAR 1.2 & Page Super-Controls ───────

    pub async fn list_cache_storages(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        origin: &str,
    ) -> Result<Vec<CacheStorageInfo>> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        sess.list_cache_storages(origin).await
    }

    pub async fn put_cache_entry(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        cache_name: &str,
        url: &str,
        status: u16,
        content_type: &str,
        body: &str,
    ) -> Result<Value> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        sess.put_cache_entry(cache_name, url, status, content_type, body)
            .await
    }

    pub async fn delete_cache_entry(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        cache_name: &str,
        url: &str,
    ) -> Result<bool> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        sess.delete_cache_entry(cache_name, url).await
    }

    pub async fn list_indexed_db(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        origin: &str,
    ) -> Result<Vec<IndexedDbInfo>> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        sess.list_indexed_db(origin).await
    }

    pub async fn export_har(&self, avatar_id: &str, tab_id: Option<&str>) -> Result<Value> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        sess.export_har().await
    }

    pub async fn print_pdf(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        landscape: bool,
        print_background: bool,
    ) -> Result<(String, usize)> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        let b64 = sess.print_pdf(landscape, print_background).await?;
        let byte_len = base64_decoded_len(&b64);
        Ok((b64, byte_len))
    }

    pub async fn wait_for(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        selector: Option<&str>,
        text: Option<&str>,
        url_contains: Option<&str>,
        timeout_ms: u64,
    ) -> Result<Value> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        sess.wait_for(selector, text, url_contains, timeout_ms)
            .await
    }

    pub async fn scroll_page(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        x: Option<f64>,
        y: Option<f64>,
        delta_x: Option<f64>,
        delta_y: Option<f64>,
        selector: Option<&str>,
    ) -> Result<Value> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        sess.scroll_page(x, y, delta_x, delta_y, selector).await
    }

    async fn get_or_reconnect_primary_cdp(&self, avatar_id: &str) -> Result<Arc<CdpSession>> {
        if let Some(existing) = self
            .live
            .lock()
            .await
            .get(avatar_id)
            .and_then(|inst| inst.primary_cdp.clone())
        {
            return Ok(existing);
        }
        let port = self.require_cdp_port(avatar_id).await?;
        let fresh = Arc::new(CdpSession::connect_first_page(port).await?);
        if let Some(inst) = self.live.lock().await.get_mut(avatar_id) {
            inst.primary_cdp = Some(fresh.clone());
        }
        Ok(fresh)
    }

    pub async fn emulate_media(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        media: Option<&str>,
        color_scheme: Option<&str>,
        reduced_motion: Option<&str>,
    ) -> Result<()> {
        if let Some(tid) = tab_id.filter(|s| !s.trim().is_empty()) {
            let port = self.require_cdp_port(avatar_id).await?;
            let sess = CdpSession::connect_tab(port, Some(tid)).await?;
            return sess.emulate_media(media, color_scheme, reduced_motion).await;
        }
        // Prefer persistent primary CDP session so Emulation.setEmulatedMedia remains active.
        let primary = self.get_or_reconnect_primary_cdp(avatar_id).await?;
        if primary
            .emulate_media(media, color_scheme, reduced_motion)
            .await
            .is_ok()
        {
            return Ok(());
        }
        // Reconnect once if previous primary session closed (e.g. target recreated).
        let port = self.require_cdp_port(avatar_id).await?;
        let fresh = Arc::new(CdpSession::connect_first_page(port).await?);
        fresh
            .emulate_media(media, color_scheme, reduced_motion)
            .await?;
        if let Some(inst) = self.live.lock().await.get_mut(avatar_id) {
            inst.primary_cdp = Some(fresh);
        }
        Ok(())
    }

    pub async fn set_download_dir(&self, avatar_id: &str, download_path: &str) -> Result<bool> {
        let trimmed = download_path.trim();
        if trimmed.is_empty() {
            return Err(AvkError::InvalidArg("download_path must not be empty".into()));
        }
        std::fs::create_dir_all(trimmed)?;
        let mut profile = self.store.get_avatar(avatar_id)?;
        profile.home.downloads_dir = Some(trimmed.to_string());
        self.store.upsert_avatar(profile)?;

        let mut live_applied = false;
        if let Ok(primary) = self.get_or_reconnect_primary_cdp(avatar_id).await {
            if primary.set_download_dir(trimmed).await.is_ok() {
                live_applied = true;
            }
        }
        Ok(live_applied)
    }

    // ─── Per-Avatar Proxy Virtual Hosts, Blocklist, Latency & Traffic Clear ─

    pub async fn set_proxy_host_overrides(
        &self,
        avatar_id: &str,
        host_overrides: BTreeMap<String, String>,
    ) -> Result<bool> {
        let mut profile = self.store.get_avatar(avatar_id)?;
        profile.network.host_overrides = host_overrides.clone();
        self.store.upsert_avatar(profile)?;

        let mut live_applied = false;
        if let Some(inst) = self.live.lock().await.get(avatar_id) {
            if let Some(ref px) = inst.proxy {
                px.set_host_overrides(host_overrides).await;
                live_applied = true;
            }
        }
        Ok(live_applied)
    }

    pub async fn set_proxy_blocked_hosts(
        &self,
        avatar_id: &str,
        blocked_hosts: Vec<String>,
    ) -> Result<bool> {
        let mut profile = self.store.get_avatar(avatar_id)?;
        profile.network.blocked_hosts = blocked_hosts.clone();
        self.store.upsert_avatar(profile)?;

        let mut live_applied = false;
        if let Some(inst) = self.live.lock().await.get(avatar_id) {
            if let Some(ref px) = inst.proxy {
                px.set_blocked_hosts(blocked_hosts).await;
                live_applied = true;
            }
        }
        Ok(live_applied)
    }

    pub async fn set_proxy_latency(&self, avatar_id: &str, latency_ms: u64) -> Result<bool> {
        let mut profile = self.store.get_avatar(avatar_id)?;
        profile.network.latency_ms = latency_ms;
        self.store.upsert_avatar(profile)?;

        let mut live_applied = false;
        if let Some(inst) = self.live.lock().await.get(avatar_id) {
            if let Some(ref px) = inst.proxy {
                px.set_latency_ms(latency_ms).await;
                live_applied = true;
            }
        }
        Ok(live_applied)
    }

    pub async fn clear_proxy_traffic(&self, avatar_id: &str) -> Result<bool> {
        let live = self.live.lock().await;
        let inst = live
            .get(avatar_id)
            .ok_or_else(|| AvkError::NotFound(format!("avatar {avatar_id} not running")))?;
        if let Some(ref px) = inst.proxy {
            px.clear_traffic().await;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    // ─── Process Tree Resource Telemetry & Guarded Heap String Extractor ────

    pub async fn collect_avatar_metrics(&self, avatar_id: &str) -> Result<ProcessTreeMetrics> {
        let root_pid = self.require_root_pid(avatar_id).await?;
        collect_tree_metrics(root_pid)
    }

    pub async fn extract_avatar_strings(
        &self,
        avatar_id: &str,
        pid: Option<u32>,
        min_len: usize,
        max_results: usize,
    ) -> Result<Vec<MemoryStringMatch>> {
        let root_pid = self.require_root_pid(avatar_id).await?;
        let target_pid = pid.unwrap_or(root_pid);
        extract_process_strings(target_pid, Some(root_pid), min_len, max_results)
    }

    // ─── AI Extraction, Site Mirror, Dialogs, WebMCP, Time Pump & Visual Diff ─

    #[allow(clippy::too_many_arguments)]
    pub async fn page_markdown(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        strip_mode: &str,
        selector: Option<&str>,
        max_bytes: usize,
        include_frames: bool,
        prefer_content_negotiation: bool,
    ) -> Result<MarkdownDumpResult> {
        match self.resolve_control_backend(avatar_id).await? {
            ControlBackend::Bidi(bidi) => {
                let ctx = resolve_bidi_context(&bidi, tab_id).await?;
                bidi.dump_markdown(&ctx, strip_mode, selector, max_bytes)
                    .await
            }
            ControlBackend::Cdp(port) => {
                let sess = CdpSession::connect_tab(port, tab_id).await?;
                sess.dump_markdown_ex(
                    strip_mode,
                    selector,
                    max_bytes,
                    include_frames,
                    prefer_content_negotiation,
                )
                .await
            }
        }
    }

    pub async fn page_semantic_tree(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        max_bytes: usize,
        include_urls: bool,
    ) -> Result<SemanticTreeResult> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        sess.capture_semantic_tree(max_bytes, include_urls).await
    }

    pub async fn page_state(&self, avatar_id: &str, tab_id: Option<&str>) -> Result<Value> {
        match self.resolve_control_backend(avatar_id).await? {
            ControlBackend::Bidi(bidi) => {
                let ctx = resolve_bidi_context(&bidi, tab_id).await?;
                bidi.page_state(&ctx).await
            }
            ControlBackend::Cdp(port) => {
                let sess = CdpSession::connect_tab(port, tab_id).await?;
                let st = sess.capture_page_state().await?;
                Ok(serde_json::to_value(st)?)
            }
        }
    }

    pub async fn page_structured_data(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
    ) -> Result<StructuredDataReport> {
        match self.resolve_control_backend(avatar_id).await? {
            ControlBackend::Bidi(bidi) => {
                let ctx = resolve_bidi_context(&bidi, tab_id).await?;
                bidi.extract_structured_data(&ctx).await
            }
            ControlBackend::Cdp(port) => {
                let sess = CdpSession::connect_tab(port, tab_id).await?;
                sess.extract_structured_data().await
            }
        }
    }

    pub async fn page_mirror_capture(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        out_dir: Option<&str>,
        max_assets: usize,
    ) -> Result<SiteMirrorResult> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        let resolved_dir = match out_dir.map(str::trim).filter(|s| !s.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => {
                let safe_id: String = avatar_id
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect();
                let ts = Utc::now().format("%Y%m%d-%H%M%S");
                self.data_root
                    .join("mirrors")
                    .join(format!("{safe_id}-{ts}"))
            }
        };
        sess.capture_site_mirror(&resolved_dir, max_assets).await
    }

    pub async fn page_handle_dialog(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        accept: bool,
        prompt_text: Option<&str>,
        arm_upcoming: bool,
    ) -> Result<Value> {
        match self.resolve_control_backend(avatar_id).await? {
            ControlBackend::Bidi(bidi) => {
                let ctx = resolve_bidi_context(&bidi, tab_id).await?;
                bidi.handle_user_prompt(&ctx, accept, prompt_text).await
            }
            ControlBackend::Cdp(port) => {
                let sess = CdpSession::connect_tab(port, tab_id).await?;
                sess.handle_js_dialog(accept, prompt_text, arm_upcoming)
                    .await
            }
        }
    }

    pub async fn page_webmcp_list(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
    ) -> Result<Value> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        sess.list_webmcp_tools().await
    }

    pub async fn page_webmcp_call(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        tool_name: &str,
        arguments: Value,
    ) -> Result<Value> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        sess.call_webmcp_tool(tool_name, arguments).await
    }

    pub async fn page_time_pump(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        dt_ms: f64,
        frames: u64,
        reseed: Option<u32>,
    ) -> Result<Value> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        let step_ms = if dt_ms.is_finite() { dt_ms } else { 16.0 };
        let frame_count = frames.clamp(1, 600);
        let reseed_json = serde_json::to_string(&reseed)?;

        let js = format!(
            r#"(() => {{
  const g = typeof window !== 'undefined' ? window : globalThis;
  const frozen = Boolean(g.__AVK_FREEZE_INSTALLED__ && typeof g.__avkPump === 'function');
  let reseeded = null;
  const nextSeed = {reseed_json};
  if (nextSeed !== null && typeof g.__avkReseed === 'function') {{
    reseeded = g.__avkReseed(nextSeed);
  }}
  if (!frozen) {{
    return {{
      frozen: false,
      now_ms: Date.now(),
      perf_now: (typeof performance !== 'undefined' && typeof performance.now === 'function') ? performance.now() : 0,
      frames_pumped: 0,
      reseeded
    }};
  }}
  const res = g.__avkPump({step_ms}, {frame_count});
  return {{
    frozen: true,
    now_ms: (res && typeof res.epochMs === 'number') ? res.epochMs : Date.now(),
    perf_now: (res && typeof res.perfNow === 'number') ? res.perfNow : 0,
    frames_pumped: (res && typeof res.framesPumped === 'number') ? res.framesPumped : {frame_count},
    reseeded
  }};
}})()"#
        );

        let val = sess.eval_js(&js).await?;
        Ok(json!({
            "frozen": val.get("frozen").and_then(|v| v.as_bool()).unwrap_or(false),
            "now_ms": val.get("now_ms").cloned().unwrap_or(json!(0)),
            "perf_now": val.get("perf_now").cloned().unwrap_or(json!(0)),
            "frames_pumped": val.get("frames_pumped").and_then(|v| v.as_u64()).unwrap_or(0),
            "reseeded": val.get("reseeded").cloned().unwrap_or(Value::Null)
        }))
    }

    pub async fn activate_tab(&self, avatar_id: &str, tab_id: &str) -> Result<String> {
        match self.resolve_control_backend(avatar_id).await? {
            ControlBackend::Bidi(bidi) => {
                bidi.activate_tab(tab_id).await?;
                Ok("activated".into())
            }
            ControlBackend::Cdp(port) => {
                let http_res = avk_cdp::activate_tab(port, tab_id).await;
                if let Ok(sess) = CdpSession::connect_tab(port, Some(tab_id)).await {
                    let _ = sess.activate_tab().await;
                }
                match http_res {
                    Ok(msg) => Ok(msg),
                    Err(err) => {
                        // Fallback: bringToFront alone if /json/activate is unsupported on this target
                        let sess = CdpSession::connect_tab(port, Some(tab_id))
                            .await
                            .map_err(|_| err)?;
                        sess.activate_tab().await?;
                        Ok("activated".into())
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn agent_scroll_wheel(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        smooth: bool,
    ) -> Result<()> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        if smooth {
            sess.dispatch_smooth_scroll(x, y, delta_x, delta_y).await
        } else {
            sess.dispatch_scroll(x, y, delta_x, delta_y).await
        }
    }

    pub async fn agent_act_ex(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        target: &str,
        action: &str,
        text: Option<&str>,
        opts: &AgentActOptions,
    ) -> Result<Value> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        sess.agent_act_ex(target, action, text, opts).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn wait_for_advanced(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        wait_until: Option<&str>,
        selector: Option<&str>,
        text: Option<&str>,
        url_contains: Option<&str>,
        wait_script: Option<&str>,
        timeout_ms: u64,
    ) -> Result<Value> {
        let port = self.require_cdp_port(avatar_id).await?;
        let sess = CdpSession::connect_tab(port, tab_id).await?;
        sess.wait_for_advanced(
            wait_until,
            selector,
            text,
            url_contains,
            wait_script,
            timeout_ms,
        )
        .await
    }

    pub async fn screenshot_opts(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        format: &str,
        quality: Option<u8>,
        full_page: bool,
        auto_jpeg_fallback: bool,
    ) -> Result<ScreenshotResult> {
        match self.resolve_control_backend(avatar_id).await? {
            ControlBackend::Bidi(bidi) => {
                let ctx = resolve_bidi_context(&bidi, tab_id).await?;
                let b64 = bidi.capture_screenshot(&ctx).await?;
                let byte_len = base64_decoded_len(&b64);
                Ok(ScreenshotResult {
                    format: "png".to_string(),
                    width_hint: None,
                    height_hint: None,
                    byte_len,
                    fallback_used: false,
                    base64: b64,
                })
            }
            ControlBackend::Cdp(port) => {
                let sess = CdpSession::connect_tab(port, tab_id).await?;
                sess.capture_screenshot_opts(format, quality, full_page, auto_jpeg_fallback)
                    .await
            }
        }
    }

    pub async fn snapshot_visual_diff(
        &self,
        avatar_id: Option<&str>,
        image_a_base64: &str,
        image_b_base64: &str,
    ) -> Result<VisualDiffReport> {
        let port = if let Some(aid) = avatar_id.map(str::trim).filter(|s| !s.is_empty()) {
            self.require_cdp_port(aid).await?
        } else {
            let mut live = self.live.lock().await;
            let mut chosen: Option<u16> = None;
            for inst in live.values_mut() {
                if inst.process.is_alive()
                    && !(inst.primary_bidi.is_some() && inst.primary_cdp.is_none())
                {
                    if let Some(p) = inst.cdp_port {
                        inst.last_activity_epoch_secs
                            .store(now_epoch_secs(), Ordering::Release);
                        chosen = Some(p);
                        break;
                    }
                }
            }
            chosen.ok_or_else(|| {
                AvkError::NotFound(
                    "no running CDP-capable avatar available for snapshot.visual_diff".into(),
                )
            })?
        };
        let sess = CdpSession::connect_first_page(port).await?;
        sess.compute_visual_diff(image_a_base64, image_b_base64)
            .await
    }

    // ─── In-Page DevTools Overlay, Resource-Type Block & SSRF Guard ─────────

    pub async fn toggle_inpage_devtools(
        &self,
        avatar_id: &str,
        tab_id: Option<&str>,
        enable: Option<bool>,
        persist: bool,
    ) -> Result<Value> {
        let mut profile = self.store.get_avatar(avatar_id)?;
        let devtools_js = avk_core::identity_js::build_inpage_devtools_js(
            &profile.name,
            profile.network.proxy_url.as_deref().unwrap_or("direct"),
            profile.identity.user_agent.as_deref().unwrap_or("default"),
        );

        let (live_running, current_live_injected, live_cdp_port, live_bidi) = {
            let live = self.live.lock().await;
            match live.get(avatar_id) {
                Some(inst) => (
                    true,
                    inst.inpage_devtools_injected,
                    if inst.primary_bidi.is_some() && inst.primary_cdp.is_none() {
                        None
                    } else {
                        inst.cdp_port
                    },
                    inst.primary_bidi.clone(),
                ),
                None => (false, profile.extensions.inpage_devtools, None, None),
            }
        };

        let target_enabled = enable.unwrap_or_else(|| {
            if live_running {
                !current_live_injected
            } else {
                !profile.extensions.inpage_devtools
            }
        });

        if persist {
            profile.extensions.inpage_devtools = target_enabled;
            self.store.upsert_avatar(profile)?;
        }

        let mut cdp_applied = false;
        let mut proxy_applied = false;

        if let Some(ref bidi) = live_bidi {
            if let Ok(ctx) = resolve_bidi_context(bidi, tab_id).await {
                if enable.is_none() {
                    if bidi.eval_js(&ctx, &devtools_js).await.is_ok() {
                        cdp_applied = true;
                        let _ = bidi.add_preload_script(&devtools_js).await;
                    }
                } else if target_enabled {
                    let ensure_js = format!(
                        "if (!window.__AVK_DEVTOOLS_MOUNTED__) {{ {devtools_js} }} else {{ true }}"
                    );
                    if bidi.eval_js(&ctx, &ensure_js).await.is_ok() {
                        cdp_applied = true;
                        let _ = bidi.add_preload_script(&devtools_js).await;
                    }
                } else {
                    let remove_js = r#"(() => {
  const h = document.getElementById('__avk_devtools_host__');
  if (h) h.remove();
  try { delete window.__AVK_DEVTOOLS_MOUNTED__; } catch (_) { window.__AVK_DEVTOOLS_MOUNTED__ = false; }
  try { delete window.__AVK_DEVTOOLS_TOGGLE__; } catch (_) {}
  return true;
})()"#;
                    if bidi.eval_js(&ctx, remove_js).await.is_ok() {
                        cdp_applied = true;
                    }
                }
            }
        } else if let Some(port) = live_cdp_port {
            if let Ok(sess) = CdpSession::connect_tab(port, tab_id).await {
                if enable.is_none() {
                    // Explicit toggle: mount if absent, or toggle panel visibility if already mounted.
                    if sess.eval_js(&devtools_js).await.is_ok() {
                        cdp_applied = true;
                        let _ = sess
                            .send(
                                "Page.addScriptToEvaluateOnNewDocument",
                                json!({ "source": devtools_js }),
                            )
                            .await;
                    }
                } else if target_enabled {
                    let ensure_js = format!(
                        "if (!window.__AVK_DEVTOOLS_MOUNTED__) {{ {devtools_js} }} else {{ true }}"
                    );
                    if sess.eval_js(&ensure_js).await.is_ok() {
                        cdp_applied = true;
                        let _ = sess
                            .send(
                                "Page.addScriptToEvaluateOnNewDocument",
                                json!({ "source": devtools_js }),
                            )
                            .await;
                    }
                } else {
                    let remove_js = r#"(() => {
  const h = document.getElementById('__avk_devtools_host__');
  if (h) h.remove();
  try { delete window.__AVK_DEVTOOLS_MOUNTED__; } catch (_) { window.__AVK_DEVTOOLS_MOUNTED__ = false; }
  try { delete window.__AVK_DEVTOOLS_TOGGLE__; } catch (_) {}
  return true;
})()"#;
                    if sess.eval_js(remove_js).await.is_ok() {
                        cdp_applied = true;
                    }
                }
            }
        }

        if let Some(inst) = self.live.lock().await.get_mut(avatar_id) {
            if let Some(ref px) = inst.proxy {
                if cdp_applied {
                    // Keep proxy clean when CDP owns injection to avoid double-toggle.
                    px.set_inpage_devtools_js(None).await;
                } else {
                    px.set_inpage_devtools_js(if target_enabled {
                        Some(devtools_js)
                    } else {
                        None
                    })
                    .await;
                    proxy_applied = true;
                }
            }
            inst.inpage_devtools_injected = target_enabled;
            inst.last_activity_epoch_secs
                .store(now_epoch_secs(), Ordering::Release);
        }

        Ok(json!({
            "ok": true,
            "avatar_id": avatar_id,
            "enabled": target_enabled,
            "persisted": persist,
            "cdp_applied": cdp_applied,
            "proxy_applied": proxy_applied
        }))
    }

    pub async fn set_proxy_resource_block(
        &self,
        avatar_id: &str,
        blocked_resource_types: Vec<String>,
    ) -> Result<bool> {
        let mut profile = self.store.get_avatar(avatar_id)?;
        profile.network.blocked_resource_types = blocked_resource_types.clone();
        self.store.upsert_avatar(profile)?;

        let mut live_applied = false;
        {
            let live = self.live.lock().await;
            if let Some(inst) = live.get(avatar_id) {
                *inst.blocked_resource_types.write().await = blocked_resource_types;
                inst.last_activity_epoch_secs
                    .store(now_epoch_secs(), Ordering::Release);
                live_applied = true;
            }
        }
        if live_applied {
            self.ensure_live_fetch_interceptors_attached(avatar_id)
                .await;
        }
        Ok(live_applied)
    }

    pub async fn set_proxy_ssrf_guard(
        &self,
        avatar_id: &str,
        block_private_networks: bool,
        blocked_cidrs: Option<Vec<String>>,
    ) -> Result<(Vec<String>, bool)> {
        let mut profile = self.store.get_avatar(avatar_id)?;
        profile.network.block_private_networks = block_private_networks;
        if let Some(cidrs) = blocked_cidrs {
            profile.network.blocked_cidrs = cidrs;
        }
        let effective_cidrs = profile.network.blocked_cidrs.clone();
        self.store.upsert_avatar(profile)?;

        let mut live_applied = false;
        if let Some(inst) = self.live.lock().await.get(avatar_id) {
            if let Some(ref px) = inst.proxy {
                px.set_ssrf_guard(block_private_networks, effective_cidrs.clone())
                    .await;
                live_applied = true;
            }
            inst.last_activity_epoch_secs
                .store(now_epoch_secs(), Ordering::Release);
        }
        Ok((effective_cidrs, live_applied))
    }

    // ─── Pure-Rust Fast Fetch Engine ("轻羽法相"), EasyList, Rate Limit & BiDi ─

    pub async fn fast_fetch(&self, params: Value) -> Result<FastFetchResult> {
        let easylist_enabled = params
            .get("easylist_enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let sanitized = match params {
            Value::Object(mut map) => {
                map.retain(|_, v| !v.is_null());
                Value::Object(map)
            }
            other => other,
        };

        let mut req: FastFetchRequest = serde_json::from_value(sanitized)
            .map_err(|e| AvkError::InvalidArg(format!("invalid fast.fetch params: {e}")))?;

        if req.url.trim().is_empty() {
            return Err(AvkError::InvalidArg("missing string param 'url'".into()));
        }

        if easylist_enabled {
            let mut merged = avk_core::adblock::builtin_tracker_rules();
            merged.extend(req.easylist_rules);
            req.easylist_rules = merged;
        }

        self.fast_fetch.fetch(req).await
    }

    pub async fn fast_session_list(&self) -> Value {
        let sessions = self.fast_fetch.list_sessions().await;
        json!({ "sessions": sessions })
    }

    pub async fn fast_session_clear(&self, session_id: Option<&str>) -> Value {
        let clean = session_id.map(str::trim).filter(|s| !s.is_empty());
        let cleared = self.fast_fetch.clear_session(clean).await;
        json!({ "cleared": cleared })
    }

    pub async fn set_proxy_easylist(
        &self,
        avatar_id: &str,
        enabled: bool,
        rules: Option<Vec<String>>,
        use_builtin_trackers: bool,
    ) -> Result<Value> {
        let mut profile = self.store.get_avatar(avatar_id)?;
        profile.network.easylist_enabled = enabled;
        if let Some(r) = rules {
            profile.network.easylist_rules = r;
        }
        let effective_rules = profile.network.easylist_rules.clone();
        self.store.upsert_avatar(profile)?;

        let mut live_applied = false;
        let mut live_rule_count: Option<usize> = None;
        if let Some(inst) = self.live.lock().await.get(avatar_id) {
            if let Some(ref px) = inst.proxy {
                let count = px
                    .set_easylist(enabled, effective_rules.clone(), use_builtin_trackers)
                    .await;
                live_rule_count = Some(count);
                live_applied = true;
            }
            inst.last_activity_epoch_secs
                .store(now_epoch_secs(), Ordering::Release);
        }

        let rule_count = match live_rule_count {
            Some(c) => c,
            None => {
                if enabled {
                    avk_core::adblock::EasyListEngine::compile(
                        &effective_rules,
                        use_builtin_trackers,
                    )
                    .rule_count()
                } else {
                    0
                }
            }
        };

        Ok(json!({
            "ok": true,
            "avatar_id": avatar_id,
            "enabled": enabled,
            "rule_count": rule_count,
            "use_builtin_trackers": use_builtin_trackers,
            "live_applied": live_applied
        }))
    }

    pub async fn set_proxy_rate_limit(
        &self,
        avatar_id: &str,
        host_rate_limit_ms: u64,
        host_rate_limit_burst: u32,
    ) -> Result<Value> {
        let mut profile = self.store.get_avatar(avatar_id)?;
        profile.network.host_rate_limit_ms = host_rate_limit_ms;
        profile.network.host_rate_limit_burst = host_rate_limit_burst;
        self.store.upsert_avatar(profile)?;

        let mut live_applied = false;
        if let Some(inst) = self.live.lock().await.get(avatar_id) {
            if let Some(ref px) = inst.proxy {
                px.set_rate_limit(host_rate_limit_ms, host_rate_limit_burst)
                    .await;
                live_applied = true;
            }
            inst.last_activity_epoch_secs
                .store(now_epoch_secs(), Ordering::Release);
        }

        Ok(json!({
            "ok": true,
            "avatar_id": avatar_id,
            "host_rate_limit_ms": host_rate_limit_ms,
            "host_rate_limit_burst": host_rate_limit_burst,
            "live_applied": live_applied
        }))
    }

    pub async fn bidi_status(&self, avatar_id: &str) -> Result<Value> {
        let snapshot = {
            let mut live = self.live.lock().await;
            let is_dead = live
                .get_mut(avatar_id)
                .map(|inst| !inst.process.is_alive())
                .unwrap_or(false);
            if is_dead {
                live.remove(avatar_id);
            }
            live.get(avatar_id).map(|inst| {
                inst.last_activity_epoch_secs
                    .store(now_epoch_secs(), Ordering::Release);
                (
                    inst.primary_bidi.clone(),
                    inst.primary_cdp.is_some(),
                    inst.cdp_port,
                    inst.cdp_ws_url.clone(),
                )
            })
        };

        let Some((primary_bidi, has_primary_cdp, cdp_port, cdp_ws_url)) = snapshot else {
            return Ok(json!({
                "avatar_id": avatar_id,
                "connected": false,
                "protocol": "none",
                "port": Value::Null,
                "endpoint": Value::Null,
                "session_id": Value::Null,
                "browser_name": Value::Null,
                "browser_version": Value::Null,
                "context_count": 0
            }));
        };

        if let Some(bidi) = primary_bidi {
            let info = bidi.info();
            let context_count = tokio::time::timeout(
                Duration::from_secs(3),
                bidi.send("browsingContext.getTree", json!({})),
            )
            .await
            .ok()
            .and_then(|r| r.ok())
            .and_then(|v| {
                v.get("contexts")
                    .and_then(|c| c.as_array())
                    .map(|a| a.len())
            })
            .unwrap_or(0);
            return Ok(json!({
                "avatar_id": avatar_id,
                "connected": true,
                "protocol": "webdriver_bidi",
                "port": info.port,
                "endpoint": format!("ws://127.0.0.1:{}/session", info.port),
                "session_id": info.session_id,
                "browser_name": info.browser_name,
                "browser_version": info.browser_version,
                "context_count": context_count
            }));
        }

        if let Some(port) = cdp_port {
            let context_count = tokio::time::timeout(
                Duration::from_millis(500),
                avk_cdp::list_page_tabs(port),
            )
            .await
            .ok()
            .and_then(|r| r.ok())
            .map(|tabs| tabs.len())
            .unwrap_or(0);
            return Ok(json!({
                "avatar_id": avatar_id,
                "connected": has_primary_cdp || context_count > 0,
                "protocol": "cdp",
                "port": port,
                "endpoint": cdp_ws_url,
                "session_id": Value::Null,
                "browser_name": Value::Null,
                "browser_version": Value::Null,
                "context_count": context_count
            }));
        }

        Ok(json!({
            "avatar_id": avatar_id,
            "connected": false,
            "protocol": "none",
            "port": Value::Null,
            "endpoint": Value::Null,
            "session_id": Value::Null,
            "browser_name": Value::Null,
            "browser_version": Value::Null,
            "context_count": 0
        }))
    }

    pub async fn bidi_raw(&self, avatar_id: &str, method: &str, params: Value) -> Result<Value> {
        let trimmed = method.trim();
        if trimmed.is_empty() {
            return Err(AvkError::InvalidArg("BiDi method must not be empty".into()));
        }
        let bidi = {
            let live = self.live.lock().await;
            let inst = live
                .get(avatar_id)
                .ok_or_else(|| AvkError::NotFound(format!("avatar {avatar_id} is not running")))?;
            inst.last_activity_epoch_secs
                .store(now_epoch_secs(), Ordering::Release);
            inst.primary_bidi.clone().ok_or_else(|| {
                AvkError::Unsupported(format!(
                    "avatar {avatar_id} has no active WebDriver BiDi session"
                ))
            })?
        };
        bidi.send(trimmed, params).await
    }

    // ─── Agent Session Recorder & Deterministic Script Export ───────────────

    /// Hook called by `execute_pumen` after a command succeeds.
    ///
    /// When a recording session is active, records browser/agent/page/tab/proxy commands while
    /// skipping control/introspection commands (`script.*`, `system.*`, `ping`, `runtime.states`,
    /// `route.pending_list`, `journal.list`, `gateway.endpoints`), reverse-scrubs any known
    /// `AVK_*` env var secret values into `$AVK_<KEY>` placeholders, and smartly coalesces waits.
    pub async fn maybe_record_command(&self, command: &str, params: &Value) {
        if should_skip_recording(command) {
            return;
        }

        let mut guard = self.recorder.lock().await;
        let Some(rec) = guard.as_mut() else {
            return;
        };

        if let Some(ref filter_aid) = rec.avatar_id {
            let cmd_aid = params
                .get("avatar_id")
                .or_else(|| params.get("id"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(aid) = cmd_aid {
                if aid != filter_aid {
                    return;
                }
            }
        }

        let env_secrets: Vec<(String, String)> = std::env::vars()
            .filter(|(k, _)| k.starts_with("AVK_"))
            .collect();
        let scrubbed_params = avk_core::scripts::scrub_secrets_in_value(params, &env_secrets);
        let step = ScriptStep {
            command: command.to_string(),
            params: scrubbed_params,
            note: None,
            recorded_at: Utc::now().to_rfc3339(),
        };
        avk_core::scripts::push_recorded_step(&mut rec.steps, step);
    }

    pub async fn script_record_start(
        &self,
        avatar_id: Option<String>,
        name: Option<String>,
        description: Option<String>,
    ) -> Result<Value> {
        let now = Utc::now();
        let clean_name = name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("录制脚本 {}", now.format("%m-%d %H:%M:%S")));
        let clean_desc = description.unwrap_or_default().trim().to_string();
        let clean_aid = avatar_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let rec = ActiveRecording {
            session_id: uuid::Uuid::new_v4().to_string(),
            name: clean_name,
            description: clean_desc,
            avatar_id: clean_aid,
            steps: Vec::new(),
            started_at: now.to_rfc3339(),
        };

        let resp = json!({
            "recording": true,
            "session_id": rec.session_id,
            "name": rec.name,
            "description": rec.description,
            "avatar_id": rec.avatar_id,
            "started_at": rec.started_at
        });
        *self.recorder.lock().await = Some(rec);
        Ok(resp)
    }

    pub async fn script_record_stop(
        &self,
        save: bool,
        name: Option<String>,
        description: Option<String>,
    ) -> Result<Value> {
        let rec = self
            .recorder
            .lock()
            .await
            .take()
            .ok_or_else(|| AvkError::NotFound("no active script recording session".into()))?;

        let final_name = name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or(rec.name);
        let final_desc = description
            .map(|s| s.trim().to_string())
            .unwrap_or(rec.description);
        let read_only_safe = avk_core::scripts::compute_read_only_safe(&rec.steps);
        let now = Utc::now().to_rfc3339();

        let script = RecordedScript {
            id: rec.session_id,
            name: final_name,
            description: final_desc,
            avatar_id: rec.avatar_id,
            steps: rec.steps,
            read_only_safe,
            created_at: rec.started_at,
            updated_at: now,
        };

        if save {
            self.store.upsert_script(&script)?;
            let _ = self.store.append_journal(
                "script_save",
                script.avatar_id.as_deref(),
                &format!("保存录制脚本「{}」({} 步)", script.name, script.steps.len()),
                &script.id,
            );
        }

        Ok(json!({
            "recording": false,
            "saved": save,
            "script": script
        }))
    }

    pub async fn script_list(&self) -> Result<Value> {
        let (recording, active_name, active_steps) = {
            let guard = self.recorder.lock().await;
            match guard.as_ref() {
                Some(r) => (true, Some(r.name.clone()), r.steps.len()),
                None => (false, None, 0),
            }
        };
        let scripts = self.store.list_scripts()?;
        Ok(json!({
            "recording": recording,
            "active_name": active_name,
            "active_steps": active_steps,
            "scripts": scripts
        }))
    }

    pub fn script_delete(&self, id: &str) -> Result<bool> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Err(AvkError::InvalidArg("script id must not be empty".into()));
        }
        self.store.delete_script(trimmed)
    }

    pub fn script_export(
        &self,
        id: &str,
        format: &str,
        pumen_port_override: Option<u16>,
    ) -> Result<Value> {
        let script = self
            .store
            .get_script(id)?
            .ok_or_else(|| AvkError::NotFound(format!("recorded script {id}")))?;
        let port = pumen_port_override
            .filter(|&p| p > 0)
            .unwrap_or_else(|| self.pumen_port.load(Ordering::Relaxed));

        let (norm_fmt, content) = match format.trim().to_ascii_lowercase().as_str() {
            "" | "js" | "javascript" | "node" | "mjs" => {
                ("js", avk_core::scripts::export_script_as_js(&script, port))
            }
            "py" | "python" => (
                "python",
                avk_core::scripts::export_script_as_python(&script, port),
            ),
            "json" => ("json", serde_json::to_string_pretty(&script)?),
            other => {
                return Err(AvkError::InvalidArg(format!(
                    "unsupported script export format '{other}': expected js|python|json"
                )));
            }
        };

        Ok(json!({
            "id": script.id,
            "name": script.name,
            "format": norm_fmt,
            "pumen_port": port,
            "read_only_safe": script.read_only_safe,
            "content": content
        }))
    }

    // ─── CDP Gateway Discovery, Offline Doctor & Safe AVK_* Env Key Names ───

    pub async fn gateway_endpoints(&self, avatar_id_filter: Option<&str>) -> Value {
        let port = self.pumen_port.load(Ordering::Relaxed);
        let filter = avatar_id_filter
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let mut endpoints = Vec::new();
        {
            let mut live = self.live.lock().await;
            let dead: Vec<String> = live
                .iter_mut()
                .filter_map(|(k, v)| if !v.process.is_alive() { Some(k.clone()) } else { None })
                .collect();
            for d in dead {
                live.remove(&d);
            }

            let mut keys: Vec<String> = live.keys().cloned().collect();
            keys.sort();
            for aid in keys {
                if let Some(wanted) = filter {
                    if aid != wanted {
                        continue;
                    }
                }
                let Some(inst) = live.get(&aid) else {
                    continue;
                };
                if !inst.cdp_gateway_enabled {
                    continue;
                }
                let Some(cdp_port) = inst.cdp_port else {
                    continue;
                };
                let protocol = if inst.primary_bidi.is_some() && inst.primary_cdp.is_none() {
                    "webdriver_bidi"
                } else {
                    "cdp"
                };
                let mut ep = json!({
                    "avatar_id": aid,
                    "protocol": protocol,
                    "cdp_port": cdp_port,
                    "cdp_gateway_enabled": inst.cdp_gateway_enabled,
                    "active_ws_clients": inst.active_ws_clients.load(Ordering::Acquire),
                    "idle_timeout_secs": inst.idle_timeout_secs,
                    "last_activity_epoch_secs": inst.last_activity_epoch_secs.load(Ordering::Acquire),
                    "version_url": format!("http://127.0.0.1:{port}/cdp/{aid}/json/version"),
                    "list_url": format!("http://127.0.0.1:{port}/cdp/{aid}/json/list"),
                    "ws_base_url": format!("ws://127.0.0.1:{port}/cdp/{aid}/devtools")
                });
                if protocol == "webdriver_bidi" {
                    if let Some(obj) = ep.as_object_mut() {
                        obj.insert(
                            "bidi_ws_url".into(),
                            json!(format!("ws://127.0.0.1:{cdp_port}/session")),
                        );
                        obj.insert(
                            "gateway_bidi_ws_url".into(),
                            json!(format!("ws://127.0.0.1:{port}/cdp/{aid}/session")),
                        );
                    }
                }
                endpoints.push(ep);
            }
        }

        json!({
            "pumen_port": port,
            "gateway_base_url": format!("http://127.0.0.1:{port}"),
            "cswsh_origin_guard": true,
            "ws_heartbeat_secs": WS_HEARTBEAT_SECS,
            "endpoints": endpoints
        })
    }

    /// 100% offline environment & runtime health diagnostics (ZERO outbound network calls,
    /// ZERO browser process spawning).
    pub async fn collect_doctor_report(&self) -> DoctorReport {
        let mut checks: Vec<DoctorCheckItem> = Vec::new();

        // 1. Offline Windows platform checks (OS build, DWM, WebView2, Recycle Bin API)
        for (id, status, summary, detail) in collect_windows_doctor_checks() {
            checks.push(DoctorCheckItem {
                id,
                category: "windows".into(),
                status,
                summary,
                detail,
            });
        }

        // 2. Playwright kernels in `kernels_dir`
        let pw_kernels = scan_playwright_kernels(&self.kernels_dir);
        let pw_names: Vec<String> = pw_kernels
            .iter()
            .map(|k| format!("{} ({})", k.name, k.version))
            .collect();
        checks.push(DoctorCheckItem {
            id: "kernels.playwright".into(),
            category: "kernels".into(),
            status: if pw_kernels.is_empty() {
                "warn".into()
            } else {
                "ok".into()
            },
            summary: format!(
                "{} Playwright kernel(s) detected in {}",
                pw_kernels.len(),
                self.kernels_dir.display()
            ),
            detail: Some(if pw_names.is_empty() {
                playwright_install_hint(&self.kernels_dir, "chromium")
            } else {
                pw_names.join(", ")
            }),
        });

        // 3. Discovered installed host browsers (read-only registry + manifest scan; zero spawn)
        let host_browsers = discover_installed_browsers();
        let host_names: Vec<String> = host_browsers
            .iter()
            .take(12)
            .map(|b| format!("{} ({})", b.name, b.version))
            .collect();
        checks.push(DoctorCheckItem {
            id: "kernels.system_browsers".into(),
            category: "kernels".into(),
            status: if host_browsers.is_empty() {
                "info".into()
            } else {
                "ok".into()
            },
            summary: format!(
                "{} installed host browser(s) discovered offline",
                host_browsers.len()
            ),
            detail: if host_names.is_empty() {
                None
            } else {
                Some(host_names.join(", "))
            },
        });

        // 4. SQLite WAL store health
        let db_path_str = self.store.db_path().to_string_lossy().to_string();
        match self.store.list_avatars() {
            Ok(avatars) => {
                let scripts_count = self.store.list_scripts().map(|s| s.len()).unwrap_or(0);
                checks.push(DoctorCheckItem {
                    id: "store.sqlite".into(),
                    category: "storage".into(),
                    status: "ok".into(),
                    summary: format!(
                        "SQLite WAL store healthy ({} avatar(s), {} script(s))",
                        avatars.len(),
                        scripts_count
                    ),
                    detail: Some(db_path_str),
                });
            }
            Err(e) => {
                checks.push(DoctorCheckItem {
                    id: "store.sqlite".into(),
                    category: "storage".into(),
                    status: "error".into(),
                    summary: format!("SQLite store check failed: {e}"),
                    detail: Some(db_path_str),
                });
            }
        }

        // 5. Optional Tier 2 Hook DLL availability
        let hook_ready = self
            .hook_dll_path
            .as_ref()
            .map(|p| p.is_file())
            .unwrap_or(false);
        checks.push(DoctorCheckItem {
            id: "runtime.hook_dll".into(),
            category: "runtime".into(),
            status: if hook_ready { "ok".into() } else { "info".into() },
            summary: if hook_ready {
                "Optional Tier 2 AvalokiteHook.dll available".into()
            } else {
                "Optional Tier 2 AvalokiteHook.dll not present (Tier 3 baseline active)".into()
            },
            detail: self
                .hook_dll_path
                .as_ref()
                .map(|p| p.to_string_lossy().to_string()),
        });

        // 6. Pumen loopback port status
        let pumen_port = self.pumen_port.load(Ordering::Relaxed);
        let running_count = self.live.lock().await.len();
        checks.push(DoctorCheckItem {
            id: "runtime.pumen_port".into(),
            category: "runtime".into(),
            status: if pumen_port > 0 {
                "ok".into()
            } else {
                "warn".into()
            },
            summary: format!(
                "Pumen loopback gateway port {pumen_port} ({running_count} running avatar(s))"
            ),
            detail: Some(format!("http://127.0.0.1:{pumen_port}")),
        });

        let ok = !checks
            .iter()
            .any(|c| c.status == "error" || c.status == "fail");

        DoctorReport {
            ok,
            version: avk_core::APP_VERSION.to_string(),
            platform: std::env::consts::OS.to_string(),
            checked_at: Utc::now().to_rfc3339(),
            checks,
        }
    }

    /// Return names ONLY of currently defined `AVK_*` environment variables (never values).
    pub fn list_env_keys(&self) -> Value {
        json!({
            "prefix": "AVK_",
            "keys": avk_core::scripts::list_avk_env_key_names()
        })
    }

    #[cfg(test)]
    pub(crate) async fn insert_test_live_instance(
        &self,
        avatar_id: &str,
        cdp_port: Option<u16>,
        cdp_gateway_enabled: bool,
        idle_timeout_secs: u64,
    ) -> (Arc<AtomicUsize>, Arc<AtomicU64>) {
        #[cfg(windows)]
        let (exe, args) = {
            let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
            (
                PathBuf::from(sys_root).join("System32").join("PING.EXE"),
                vec!["-n".to_string(), "60".to_string(), "127.0.0.1".to_string()],
            )
        };
        #[cfg(not(windows))]
        let (exe, args) = (PathBuf::from("/bin/sleep"), vec!["60".to_string()]);

        let spec = LaunchSpec {
            avatar_id: avatar_id.to_string(),
            kernel_kind: KernelKind::Chromium,
            executable: exe,
            args,
            env_overrides: BTreeMap::new(),
            data_dir: self.data_root.join("test_live").join(avatar_id),
            downloads_dir: self.data_root.join("test_live").join(avatar_id).join("dl"),
            cdp_port,
            local_proxy_port: None,
            window_mode: WindowMode::Headless,
            possession_tier: PossessionTier::Tier3Baseline,
            memory_limit_mb: None,
            preload_scripts: Vec::new(),
        };
        let proc = spawn_managed_browser(&spec, None).expect("spawn test stub process");
        let active_ws_clients = Arc::new(AtomicUsize::new(0));
        let last_activity_epoch_secs = Arc::new(AtomicU64::new(now_epoch_secs()));
        let inst = LiveInstance {
            avatar_id: avatar_id.to_string(),
            process: proc,
            cdp_port,
            cdp_ws_url: cdp_port.map(|p| format!("ws://127.0.0.1:{p}/devtools/browser/test")),
            primary_cdp: None,
            primary_bidi: None,
            proxy: None,
            fetch_rules: Arc::new(RwLock::new(Vec::new())),
            blocked_resource_types: Arc::new(RwLock::new(Vec::new())),
            fetch_tasks: Vec::new(),
            started_at: Utc::now(),
            suspended: false,
            active_ws_clients: active_ws_clients.clone(),
            last_activity_epoch_secs: last_activity_epoch_secs.clone(),
            idle_timeout_secs,
            cdp_gateway_enabled,
            inpage_devtools_injected: false,
        };
        self.live.lock().await.insert(avatar_id.to_string(), inst);
        (active_ws_clients, last_activity_epoch_secs)
    }

    #[cfg(test)]
    pub(crate) async fn insert_test_bidi_live_instance(
        &self,
        avatar_id: &str,
        bidi: Arc<BidiSession>,
        cdp_gateway_enabled: bool,
    ) {
        let port = bidi.info().port;
        let _ = self
            .insert_test_live_instance(avatar_id, Some(port), cdp_gateway_enabled, 0)
            .await;
        if let Some(inst) = self.live.lock().await.get_mut(avatar_id) {
            inst.cdp_ws_url = Some(format!("ws://127.0.0.1:{port}/session"));
            inst.primary_bidi = Some(bidi);
        }
    }

    #[cfg(test)]
    pub(crate) async fn insert_test_live_instance_with_proxy(
        &self,
        avatar_id: &str,
        proxy: AvatarProxyHandle,
    ) {
        let _ = self
            .insert_test_live_instance(avatar_id, None, false, 0)
            .await;
        if let Some(inst) = self.live.lock().await.get_mut(avatar_id) {
            inst.proxy = Some(proxy);
        }
    }
}

enum ControlBackend {
    Cdp(u16),
    Bidi(Arc<BidiSession>),
}

async fn resolve_bidi_context(bidi: &BidiSession, tab_id: Option<&str>) -> Result<String> {
    if let Some(tid) = tab_id.map(str::trim).filter(|s| !s.is_empty()) {
        Ok(tid.to_string())
    } else {
        bidi.default_context().await
    }
}

fn extract_url_host(url: &str) -> Option<&str> {
    let trimmed = url.trim();
    let rest = trimmed
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(trimmed);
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
    let clean = host.trim();
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

fn should_skip_recording(command: &str) -> bool {
    let cmd = command.trim().to_ascii_lowercase();
    cmd.starts_with("script.")
        || cmd.starts_with("system.")
        || matches!(
            cmd.as_str(),
            "ping"
                | "runtime.states"
                | "route.pending_list"
                | "journal.list"
                | "gateway.endpoints"
        )
}

fn base64_decoded_len(b64: &str) -> usize {
    let mut clean_len = 0usize;
    let mut pad = 0usize;
    for b in b64.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        clean_len += 1;
        if b == b'=' {
            pad += 1;
        }
    }
    if clean_len == 0 {
        return 0;
    }
    let groups = clean_len / 4;
    let rem = clean_len % 4;
    if rem == 0 {
        (groups * 3).saturating_sub(pad.min(2))
    } else {
        let extra = match rem {
            2 => 1,
            3 => 2,
            _ => 0,
        };
        groups * 3 + extra
    }
}

fn append_log_tail(buf: &mut String, chunk: &[u8]) {
    const MAX_TAIL_BYTES: usize = 8192;
    let text = String::from_utf8_lossy(chunk);
    buf.push_str(&text);
    if buf.len() > MAX_TAIL_BYTES {
        let mut cut = buf.len() - MAX_TAIL_BYTES;
        while cut < buf.len() && !buf.is_char_boundary(cut) {
            cut += 1;
        }
        buf.drain(..cut);
    }
}

fn find_on_path(names: &[&str]) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let cand = dir.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn resolve_playwright_cli(target: &str) -> (String, Vec<String>, String) {
    let browser_args: Vec<String> = if target == "all" {
        vec!["chromium".into(), "firefox".into(), "webkit".into()]
    } else {
        vec![target.to_string()]
    };
    let mut install_tail = vec!["install".to_string()];
    install_tail.extend(browser_args);

    if let Ok(appdata) = std::env::var("APPDATA") {
        let npm_pw = PathBuf::from(&appdata).join("npm").join("playwright.cmd");
        if npm_pw.is_file() {
            let prog = npm_pw.to_string_lossy().to_string();
            let disp = format!("\"{}\" {}", prog, install_tail.join(" "));
            return (prog, install_tail, disp);
        }
    }

    if let Some(pw) = find_on_path(&["playwright.cmd", "playwright.exe", "playwright"]) {
        let prog = pw.to_string_lossy().to_string();
        let disp = format!("{} {}", prog, install_tail.join(" "));
        return (prog, install_tail, disp);
    }

    if let Some(npx) = find_on_path(&["npx.cmd", "npx"]) {
        let prog = npx.to_string_lossy().to_string();
        let mut args = vec!["playwright".to_string()];
        args.extend(install_tail);
        let disp = format!("{} {}", prog, args.join(" "));
        return (prog, args, disp);
    }

    if find_on_path(&["py.exe", "py"]).is_some() {
        let mut args = vec!["-3.11".into(), "-m".into(), "playwright".into()];
        args.extend(install_tail);
        let disp = format!("py {}", args.join(" "));
        return ("py".into(), args, disp);
    }

    let mut args = vec!["playwright".to_string()];
    args.extend(install_tail);
    let disp = format!("npx.cmd {}", args.join(" "));
    ("npx.cmd".into(), args, disp)
}

fn build_non_cdp_forward_args(profile: &AvatarProfile, data_dir: &Path, url: &str) -> Vec<String> {
    let mut args = Vec::new();
    match profile.kernel.kind {
        KernelKind::Gecko => {
            args.push("-profile".to_string());
            args.push(data_dir.to_string_lossy().to_string());
        }
        KernelKind::WebKit => {}
        _ => {
            let udd_flag = profile
                .kernel
                .recipe_id
                .as_deref()
                .and_then(find_builtin_recipe)
                .and_then(|r| r.user_data_dir_flag)
                .unwrap_or_else(|| "--user-data-dir".to_string());
            args.push(format!("{udd_flag}={}", data_dir.to_string_lossy()));
        }
    }
    args.push(url.to_string());
    args
}

fn allocate_ephemeral_port() -> Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?.port())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_cdp_forward_args_and_env_isolation_match_per_engine() {
        let base = std::env::temp_dir().join(format!("avk-rt-fwd-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&base).unwrap();
        let fake_exe = base.join("browser.exe");
        std::fs::write(&fake_exe, b"stub").unwrap();

        // 1. Gecko: `-profile <data_dir> <url>`
        let gecko_dir = base.join("gecko_home");
        let mut gecko = AvatarProfile::default();
        gecko.kernel.kind = KernelKind::Gecko;
        gecko.kernel.recipe_id = Some("firefox-gecko".into());
        gecko.home.data_dir = gecko_dir.to_string_lossy().to_string();
        let gecko_spec = build_launch_spec(&gecko, fake_exe.clone(), None, None).unwrap();
        let gecko_args =
            build_non_cdp_forward_args(&gecko, &gecko_spec.data_dir, "https://example.org/gecko");
        assert_eq!(
            gecko_args,
            vec![
                "-profile".to_string(),
                gecko_spec.data_dir.to_string_lossy().to_string(),
                "https://example.org/gecko".to_string()
            ]
        );

        // 2. ExternalChromium with isolate_env_dirs=true: `--user-data-dir=<data_dir> <url>` + isolated env vars
        let ext_dir = base.join("ext_home");
        let mut ext = AvatarProfile::default();
        ext.kernel.kind = KernelKind::ExternalChromium;
        ext.kernel.recipe_id = Some("universal-dualcore".into());
        ext.home.data_dir = ext_dir.to_string_lossy().to_string();
        ext.home.isolate_env_dirs = true;
        let ext_spec = build_launch_spec(&ext, fake_exe.clone(), None, None).unwrap();
        let ext_args = build_non_cdp_forward_args(
            &ext,
            &ext_spec.data_dir,
            "https://example.org/takeover",
        );
        assert_eq!(
            ext_args,
            vec![
                format!("--user-data-dir={}", ext_spec.data_dir.to_string_lossy()),
                "https://example.org/takeover".to_string()
            ]
        );
        assert!(ext_spec.env_overrides.contains_key("LOCALAPPDATA"));
        assert!(ext_spec.env_overrides.contains_key("APPDATA"));
        assert!(ext_spec.env_overrides.contains_key("TEMP"));
        assert!(ext_spec.env_overrides.contains_key("TMP"));

        // 3. Electron: `--user-data-dir=<data_dir> <url>`
        let elec_dir = base.join("electron_home");
        let mut elec = AvatarProfile::default();
        elec.kernel.kind = KernelKind::Electron;
        elec.kernel.recipe_id = Some("electron-generic".into());
        elec.home.data_dir = elec_dir.to_string_lossy().to_string();
        elec.home.isolate_env_dirs = true;
        let elec_spec = build_launch_spec(&elec, fake_exe, None, None).unwrap();
        let elec_args =
            build_non_cdp_forward_args(&elec, &elec_spec.data_dir, "https://example.org/app");
        assert_eq!(
            elec_args,
            vec![
                format!("--user-data-dir={}", elec_spec.data_dir.to_string_lossy()),
                "https://example.org/app".to_string()
            ]
        );
        assert!(elec_spec.env_overrides.contains_key("LOCALAPPDATA"));

        let _ = send_to_recycle_bin(&base);
    }

    #[tokio::test]
    async fn pending_links_persist_in_sqlite_across_runtime_restart() {
        let base = std::env::temp_dir().join(format!(
            "avk-rt-pending-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let data_dir = base.join("data");
        let kernels_dir = base.join("kernels");

        let pending_id = {
            let rt1 = AvalokiteRuntime::open(data_dir.clone(), kernels_dir.clone(), None).unwrap();
            let mut rule = ProtocolRouteRule::default();
            rule.name = "Persist Ask".into();
            rule.scheme = "https".into();
            rule.host_pattern = "example.com".into();
            rule.path_pattern = "*".into();
            rule.action = "ask".into();
            rule.enabled = true;
            rule.priority = 1;
            rt1.store.upsert_protocol_route(rule).unwrap();

            let res = rt1
                .dispatch_url("https://example.com/s/persist-test", None)
                .await
                .unwrap();
            assert_eq!(res["action"], "ask_chooser");
            res["pending_id"].as_str().unwrap().to_string()
        };

        // Reopen a brand new runtime against the exact same SQLite database
        let rt2 = AvalokiteRuntime::open(data_dir, kernels_dir, None).unwrap();
        let pending = rt2.list_pending_links().await.unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, pending_id);
        assert_eq!(pending[0].url, "https://example.com/s/persist-test");
        assert_eq!(pending[0].matched_rule_name, "Persist Ask");

        let dismissed = rt2
            .resolve_pending_link(&pending_id, None, false, true)
            .await
            .unwrap();
        assert_eq!(dismissed["action"], "dismissed");
        assert!(rt2.list_pending_links().await.unwrap().is_empty());

        let _ = send_to_recycle_bin(&base);
    }

    #[tokio::test]
    async fn live_probe_blocks_anticheat_and_missing_exe_and_static_probe_plus_recipe_crud_work() {
        let base = std::env::temp_dir().join(format!(
            "avk-rt-probe-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let data_dir = base.join("data");
        let kernels_dir = base.join("kernels");
        let rt = AvalokiteRuntime::open(data_dir, kernels_dir, None).unwrap();

        // 1. Missing binary -> NotFound
        let missing = rt
            .live_probe_browser(&base.join("does_not_exist.exe").to_string_lossy(), None)
            .await;
        assert!(matches!(missing, Err(AvkError::NotFound(_))));

        // 2. Anti-cheat stub binary -> SecurityBlocked BEFORE spawn
        let ac_exe = base.join("EasyAntiCheat.exe");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(&ac_exe, b"stub").unwrap();
        let blocked = rt
            .live_probe_browser(&ac_exe.to_string_lossy(), Some(true))
            .await;
        assert!(matches!(blocked, Err(AvkError::SecurityBlocked(_))));

        // 3. Static probe + custom recipe CRUD + takeover_browser with custom recipe
        let portable_dir = base.join("CustomPortable");
        std::fs::create_dir_all(&portable_dir).unwrap();
        let portable_exe = portable_dir.join("CustomPortable.exe");
        std::fs::write(&portable_exe, b"stub").unwrap();
        std::fs::write(portable_dir.join("icudtl.dat"), b"icu").unwrap();
        std::fs::write(portable_dir.join("v8_context_snapshot.bin"), b"v8").unwrap();

        let probed = rt
            .probe_browser_binary(&portable_dir.to_string_lossy())
            .unwrap();
        assert_eq!(probed.engine_family, "chromium");
        assert!(probed.matched_recipe_id.is_none());

        assert_eq!(rt.list_recipes().unwrap().len(), 17);
        assert!(rt.mobile_ua_presets().len() >= 4);

        let saved_rec = rt.upsert_recipe(probed.synthesized_recipe.clone()).unwrap();
        assert!(saved_rec.is_custom);
        assert_eq!(rt.list_recipes().unwrap().len(), 18);

        let av = rt
            .takeover_browser(
                "Custom Takeover",
                &portable_exe.to_string_lossy(),
                &saved_rec.id,
                None,
                &[],
                false,
            )
            .unwrap();
        assert_eq!(av.kernel.recipe_id.as_deref(), Some(saved_rec.id.as_str()));

        rt.delete_recipe(&saved_rec.id).unwrap();
        assert_eq!(rt.list_recipes().unwrap().len(), 17);

        let _ = send_to_recycle_bin(&base);
    }

    #[tokio::test]
    async fn idle_reaper_skips_active_ws_clients_and_reaps_expired_avatars_with_journal() {
        let base = std::env::temp_dir().join(format!(
            "avk-rt-reap-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let rt = AvalokiteRuntime::open(base.join("data"), base.join("kernels"), None).unwrap();

        let av_active = rt
            .create_from_preset("Active WS", PresetKind::Headless)
            .unwrap();
        let av_idle = rt
            .create_from_preset("Idle Avatar", PresetKind::Headless)
            .unwrap();
        let av_never = rt
            .create_from_preset("Never Reap", PresetKind::Headless)
            .unwrap();

        let (ws_active, last_active) = rt
            .insert_test_live_instance(&av_active.id, Some(40001), true, 30)
            .await;
        let (_ws_idle, last_idle) = rt
            .insert_test_live_instance(&av_idle.id, Some(40002), true, 30)
            .await;
        let (_ws_never, last_never) = rt
            .insert_test_live_instance(&av_never.id, Some(40003), true, 0)
            .await;

        let expired_ts = now_epoch_secs().saturating_sub(120);
        ws_active.store(1, Ordering::Release);
        last_active.store(expired_ts, Ordering::Release);
        last_idle.store(expired_ts, Ordering::Release);
        last_never.store(expired_ts, Ordering::Release);

        let reaped = rt.reap_idle_avatars_once().await;
        assert_eq!(reaped, vec![av_idle.id.clone()]);

        let states = rt.runtime_states().await;
        assert!(states.iter().any(|s| s.avatar_id == av_active.id));
        assert!(states.iter().any(|s| s.avatar_id == av_never.id));
        assert!(!states.iter().any(|s| s.avatar_id == av_idle.id));

        let journal = rt.store.list_journal(20).unwrap();
        assert!(journal
            .iter()
            .any(|j| j.event == "idle_reap" && j.avatar_id.as_deref() == Some(av_idle.id.as_str())));

        let _ = rt.stop_all_avatars().await;
        let _ = send_to_recycle_bin(&base);
    }
}
