use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Supported browser kernel/engine classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KernelKind {
    Chromium,
    Gecko,
    #[serde(rename = "webkit", alias = "web_kit")]
    WebKit,
    ExternalChromium,
    Electron,
    Custom,
}

impl Default for KernelKind {
    fn default() -> Self {
        Self::Chromium
    }
}

/// Official maintained avatar presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetKind {
    Custom,
    /// Pure headless Chromium (`--headless=new`), minimal footprint, direct CDP/MCP.
    Headless,
    /// Agent-friendly headed browser: real render + screenshot, offscreen/no-activate,
    /// CDP input dispatch so it never steals the user's physical mouse or keyboard.
    AgentHeaded,
    /// Ultra-minimal modern single-kernel Chromium with zero bloat/background sync.
    BareChromium,
    /// Hardware GPU + WebGL2/WebGPU + WASM SIMD/Threads + no background throttling.
    GameWasm,
}

impl Default for PresetKind {
    fn default() -> Self {
        Self::Custom
    }
}

/// Window presentation mode for an avatar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowMode {
    Normal,
    Headless,
    /// Headed window moved offscreen & launched without stealing OS focus.
    OffscreenNoActivate,
    Minimized,
    Maximized,
}

impl Default for WindowMode {
    fn default() -> Self {
        Self::Normal
    }
}

/// Isolation / possession tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PossessionTier {
    /// Pure CLI flags + isolated UserDataFolder (zero risk, always available).
    Tier3Baseline,
    /// Optional user-mode `AvalokiteHook.dll` browser-only pre-resume injection
    /// with automatic Fire fallback to Tier 3 on any conflict.
    Tier2Hook,
}

impl Default for PossessionTier {
    fn default() -> Self {
        Self::Tier3Baseline
    }
}

/// 1. Kernel component (法相)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KernelComponent {
    pub kind: KernelKind,
    /// Registered kernel id or auto-discovered name.
    pub kernel_id: Option<String>,
    /// Explicit executable path (Playwright build, installed Chrome/Edge, portable exe).
    pub executable_path: Option<String>,
    /// Optional takeover adapter recipe id (e.g. `chrome-installed`, `edge-installed`).
    pub recipe_id: Option<String>,
    /// Additional user-supplied CLI arguments.
    pub extra_args: Vec<String>,
    /// Extra environment variables injected into the child browser process.
    pub env_vars: BTreeMap<String, String>,
    /// Optional startup URLs / tabs.
    pub startup_urls: Vec<String>,
    /// Optional single-file local HTML mote (`微尘`).
    pub mote_html_path: Option<String>,
}

impl Default for KernelComponent {
    fn default() -> Self {
        Self {
            kind: KernelKind::Chromium,
            kernel_id: None,
            executable_path: None,
            recipe_id: None,
            extra_args: Vec::new(),
            env_vars: BTreeMap::new(),
            startup_urls: Vec::new(),
            mote_html_path: None,
        }
    }
}

/// 2. Home / Storage component (居所)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HomeComponent {
    /// Physical isolated user-data directory. Always unique per avatar.
    pub data_dir: String,
    /// Optional source directory when cloned or taken over from an existing/portable browser.
    pub taken_over_from: Option<String>,
    /// Redirect `LOCALAPPDATA` / `APPDATA` env vars into `data_dir/env` for clients that ignore `--user-data-dir`.
    pub isolate_env_dirs: bool,
    /// Optional custom cache directory inside or beside `data_dir`.
    pub cache_dir: Option<String>,
    /// Disposable avatar: auto-clean ephemeral data on stop.
    #[serde(default)]
    pub ephemeral: bool,
    /// Optional isolated per-avatar downloads folder (defaults to `<data_dir>/downloads`).
    #[serde(default)]
    pub downloads_dir: Option<String>,
}

impl Default for HomeComponent {
    fn default() -> Self {
        Self {
            data_dir: String::new(),
            taken_over_from: None,
            isolate_env_dirs: false,
            cache_dir: None,
            ephemeral: false,
            downloads_dir: None,
        }
    }
}

impl HomeComponent {
    /// Effective isolated downloads directory for this avatar.
    /// Uses `downloads_dir` when configured and non-empty; otherwise `<data_dir>/downloads`.
    pub fn effective_downloads_dir(&self) -> std::path::PathBuf {
        if let Some(ref custom) = self.downloads_dir {
            let trimmed = custom.trim();
            if !trimmed.is_empty() {
                return std::path::PathBuf::from(trimmed);
            }
        }
        std::path::PathBuf::from(&self.data_dir).join("downloads")
    }
}

/// Programmable request/response/cache/page rewrite rule for local micro-proxy or CDP Fetch.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RewriteRule {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// Substring or wildcard pattern matched against full URL (e.g. `*example.com*`).
    pub url_pattern: String,
    /// Override request headers (e.g. `User-Agent`, `Cookie`, `Accept-Language`).
    pub set_request_headers: BTreeMap<String, String>,
    /// Request header names to strip before forwarding (case-insensitive).
    pub remove_request_headers: Vec<String>,
    /// Override response headers (e.g. `Cache-Control`, `Content-Type`).
    pub set_response_headers: BTreeMap<String, String>,
    /// Optional full response replacement (status + content-type + UTF-8 body).
    pub replace_status: Option<u16>,
    pub replace_content_type: Option<String>,
    pub replace_body: Option<String>,
    /// Optional partial body find/replace applied to UTF-8 text responses.
    pub body_find: Option<String>,
    pub body_replace: Option<String>,
    /// Force-disable HTTP caching (strips ETag/If-None-Match and injects `Cache-Control: no-store`).
    pub disable_cache: bool,
}

impl Default for RewriteRule {
    fn default() -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: String::new(),
            enabled: true,
            url_pattern: "*".to_string(),
            set_request_headers: BTreeMap::new(),
            remove_request_headers: Vec::new(),
            set_response_headers: BTreeMap::new(),
            replace_status: None,
            replace_content_type: None,
            replace_body: None,
            body_find: None,
            body_replace: None,
            disable_cache: false,
        }
    }
}

/// 3. Network component (行门)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkComponent {
    /// Upstream proxy URL (e.g. `http://127.0.0.1:10808`, `socks5://user:pass@host:port`).
    pub proxy_url: Option<String>,
    pub proxy_bypass: Vec<String>,
    /// Route traffic through an avatar-local loopback micro-proxy (`127.0.0.1`) for UA/header/body
    /// rewriting, live traffic logging, and clean seclusion even when target strips CDP.
    pub use_local_proxy: bool,
    /// Seclusion mode (闭关): block all non-loopback network requests without killing the browser.
    pub seclusion_offline: bool,
    /// Disable non-proxied WebRTC UDP candidates.
    pub block_webrtc_leak: bool,
    /// Programmable request/response/cache/page replacement rules.
    pub rewrite_rules: Vec<RewriteRule>,
    /// Per-avatar virtual `/etc/hosts` overrides (e.g. `"api.example.com" => "127.0.0.1:8080"`).
    #[serde(default)]
    pub host_overrides: BTreeMap<String, String>,
    /// Wildcard host blocklist (e.g. `"*.doubleclick.net"`).
    #[serde(default)]
    pub blocked_hosts: Vec<String>,
    /// Simulated proxy latency in milliseconds (0 = disabled).
    #[serde(default)]
    pub latency_ms: u64,
    /// Resource types to block via CDP/network rules (e.g. `"image"`, `"stylesheet"`, `"font"`, `"media"`, `"beacon"`, `"other"`).
    #[serde(default)]
    pub blocked_resource_types: Vec<String>,
    /// Post-DNS SSRF guard blocking loopback/RFC1918/link-local/CGNAT/ULA addresses.
    #[serde(default)]
    pub block_private_networks: bool,
    /// Custom CIDR deny rules (e.g. `"10.0.0.0/8"`, `"192.168.1.0/24"`).
    #[serde(default)]
    pub blocked_cidrs: Vec<String>,
    /// Enable clean-room EasyList ad/tracker filtering in the per-avatar local micro-proxy.
    #[serde(default)]
    pub easylist_enabled: bool,
    /// User-supplied EasyList / Adblock Plus filter lines (`||domain^`, `@@||allow^`, etc.).
    #[serde(default)]
    pub easylist_rules: Vec<String>,
    /// Per-host minimum spacing between requests in milliseconds (0 = disabled).
    #[serde(default)]
    pub host_rate_limit_ms: u64,
    /// Per-host token-bucket burst allowance when `host_rate_limit_ms > 0` (0 -> defaults to 1).
    #[serde(default)]
    pub host_rate_limit_burst: u32,
}

impl Default for NetworkComponent {
    fn default() -> Self {
        Self {
            proxy_url: None,
            proxy_bypass: vec!["127.0.0.1".to_string(), "localhost".to_string()],
            use_local_proxy: false,
            seclusion_offline: false,
            block_webrtc_leak: false,
            rewrite_rules: Vec::new(),
            host_overrides: BTreeMap::new(),
            blocked_hosts: Vec::new(),
            latency_ms: 0,
            blocked_resource_types: Vec::new(),
            block_private_networks: false,
            blocked_cidrs: Vec::new(),
            easylist_enabled: false,
            easylist_rules: Vec::new(),
            host_rate_limit_ms: 0,
            host_rate_limit_burst: 0,
        }
    }
}

impl NetworkComponent {
    /// Returns true when the avatar requires a per-avatar local loopback micro-proxy.
    pub fn needs_local_proxy(&self) -> bool {
        self.use_local_proxy
            || self.seclusion_offline
            || !self.rewrite_rules.is_empty()
            || !self.host_overrides.is_empty()
            || !self.blocked_hosts.is_empty()
            || self.latency_ms > 0
            || self.block_private_networks
            || !self.blocked_cidrs.is_empty()
            || self.easylist_enabled
            || !self.easylist_rules.is_empty()
            || self.host_rate_limit_ms > 0
    }
}

/// Optional geolocation override coordinates for `Emulation.setGeolocationOverride`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct GeoLocation {
    pub latitude: f64,
    pub longitude: f64,
    pub accuracy: f64,
}

impl Default for GeoLocation {
    fn default() -> Self {
        Self {
            latitude: 0.0,
            longitude: 0.0,
            accuracy: 100.0,
        }
    }
}

/// 4. Identity / Fixed-Fingerprint Governance component (相貌 / 示现)
/// Transparent, user-editable configuration — never a hidden black-box anti-fraud ruleset.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IdentityComponent {
    pub user_agent: Option<String>,
    /// Automatically synchronize Client Hints (`Sec-CH-UA*`) with `user_agent`.
    pub sync_client_hints: bool,
    pub platform: Option<String>,
    pub accept_language: Option<String>,
    pub locale: Option<String>,
    pub timezone: Option<String>,
    pub viewport_width: Option<u32>,
    pub viewport_height: Option<u32>,
    pub device_scale_factor: Option<f64>,
    pub is_mobile: bool,
    pub hardware_concurrency: Option<u32>,
    pub device_memory_gb: Option<f64>,
    /// Font allowlist enforced via JS/CDP shield (honoring Chrome 151+ ACG finding).
    pub font_allowlist: Vec<String>,
    pub webgl_vendor: Option<String>,
    pub webgl_renderer: Option<String>,
    /// Optional deterministic seed for user-requested Canvas noise (None = untouched).
    pub canvas_noise_seed: Option<u64>,
    pub hide_webdriver: bool,
    /// Optional geolocation override (latitude/longitude/accuracy).
    pub geolocation: Option<GeoLocation>,
    /// Extra HTTP request headers sent via CDP `Network.setExtraHTTPHeaders`.
    pub extra_headers: BTreeMap<String, String>,
    /// Optional `window.screen.width` / `availWidth` override.
    pub screen_width: Option<u32>,
    /// Optional `window.screen.height` / `availHeight` override.
    pub screen_height: Option<u32>,
    /// Optional `window.screen.colorDepth` / `pixelDepth` override.
    pub color_depth: Option<u32>,
    /// Optional deterministic seed for AudioBuffer channel data perturbation.
    pub audio_noise_seed: Option<u64>,
    /// Disable `navigator.getBattery` API surface.
    pub block_battery_api: bool,
    /// Optional deterministic seed for tiny sub-pixel ClientRects perturbation.
    #[serde(default)]
    pub client_rects_noise_seed: Option<u64>,
    /// Strip local `typ host` ICE candidates in JS `RTCPeerConnection`.
    #[serde(default)]
    pub block_webrtc_js: bool,
    /// Return deterministic non-identifying generic entries from `navigator.mediaDevices.enumerateDevices`.
    #[serde(default)]
    pub sanitize_media_devices: bool,
    /// Enable deterministic clock/PRNG/rAF freeze shim at document-start.
    #[serde(default)]
    pub deterministic_freeze: bool,
    /// Pinned `Date.now()` epoch in milliseconds (defaults to `1700000000000` when enabled and `None`).
    #[serde(default)]
    pub freeze_epoch_ms: Option<i64>,
    /// Mulberry32 `Math.random()` seed (defaults to `42` when enabled and `None`).
    #[serde(default)]
    pub freeze_seed: Option<u32>,
    /// Pause CSS animations & disable transitions when deterministic freeze is active.
    #[serde(default)]
    pub freeze_css_animations: bool,
}

impl Default for IdentityComponent {
    fn default() -> Self {
        Self {
            user_agent: None,
            sync_client_hints: true,
            platform: None,
            accept_language: None,
            locale: None,
            timezone: None,
            viewport_width: None,
            viewport_height: None,
            device_scale_factor: None,
            is_mobile: false,
            hardware_concurrency: None,
            device_memory_gb: None,
            font_allowlist: Vec::new(),
            webgl_vendor: None,
            webgl_renderer: None,
            canvas_noise_seed: None,
            hide_webdriver: false,
            geolocation: None,
            extra_headers: BTreeMap::new(),
            screen_width: None,
            screen_height: None,
            color_depth: None,
            audio_noise_seed: None,
            block_battery_api: false,
            client_rects_noise_seed: None,
            block_webrtc_js: false,
            sanitize_media_devices: false,
            deterministic_freeze: false,
            freeze_epoch_ms: None,
            freeze_seed: None,
            freeze_css_animations: false,
        }
    }
}

/// 5. Extensions & Preload Scripts component (法门与加持)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtensionComponent {
    /// Unpacked extension directories (containing `manifest.json`).
    pub extension_dirs: Vec<String>,
    /// User-supplied document-start JS scripts evaluated before page scripts.
    pub preload_scripts: Vec<PreloadScript>,
    /// Enable zero-dependency Shadow-DOM M3 In-Page Floating DevTools Overlay (慧眼浮窗).
    #[serde(default)]
    pub inpage_devtools: bool,
}

impl Default for ExtensionComponent {
    fn default() -> Self {
        Self {
            extension_dirs: Vec::new(),
            preload_scripts: Vec::new(),
            inpage_devtools: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PreloadScript {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub code: String,
}

impl Default for PreloadScript {
    fn default() -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: String::new(),
            enabled: true,
            code: String::new(),
        }
    }
}

/// OS screen-capture protection mode for an avatar window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureProtectionKind {
    None,
    MonitorBlack,
    ExcludeTransparent,
}

impl Default for CaptureProtectionKind {
    fn default() -> Self {
        Self::None
    }
}

/// 6. Window & Resource component (窗口与资源)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowComponent {
    pub mode: WindowMode,
    pub width: u32,
    pub height: u32,
    pub muted: bool,
    pub gpu_accelerated: bool,
    pub wasm_optimized: bool,
    pub possession_tier: PossessionTier,
    /// Optional Job Object memory quota in MB (enforced with a 256 MB floor).
    #[serde(default)]
    pub max_memory_mb: Option<u64>,
    /// Screen-capture protection mode (default `none`).
    #[serde(default)]
    pub capture_protection: CaptureProtectionKind,
}

impl Default for WindowComponent {
    fn default() -> Self {
        Self {
            mode: WindowMode::Normal,
            width: 1280,
            height: 800,
            muted: false,
            gpu_accelerated: true,
            wasm_optimized: false,
            possession_tier: PossessionTier::Tier3Baseline,
            max_memory_mb: None,
            capture_protection: CaptureProtectionKind::None,
        }
    }
}

impl WindowComponent {
    /// Minimum Job Object memory quota enforced when `max_memory_mb` is set.
    pub const MIN_MEMORY_LIMIT_MB: u64 = 256;

    /// Effective Job Object memory quota in MB (clamped to at least 256 MB when set).
    pub fn effective_memory_limit_mb(&self) -> Option<u64> {
        self.max_memory_mb.map(|mb| mb.max(Self::MIN_MEMORY_LIMIT_MB))
    }
}

fn default_true() -> bool {
    true
}

/// 7. Access / Open Interface component (普门接入)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AccessComponent {
    pub enable_cdp: bool,
    /// 0 = auto-assign ephemeral loopback port on launch.
    pub cdp_port: u16,
    /// Allow AI agents (MCP) to inspect or drive this avatar.
    pub allow_mcp: bool,
    /// Optional notes / metadata tags for SDK consumers.
    pub metadata: BTreeMap<String, String>,
    /// Auto-reap timeout in seconds when no CDP gateway WS clients are connected (0 = never).
    #[serde(default)]
    pub idle_timeout_secs: u64,
    /// Expose avatar through the multiplexed Pumen CDP WebSocket gateway (default `true`).
    #[serde(default = "default_true")]
    pub cdp_gateway_enabled: bool,
}

impl Default for AccessComponent {
    fn default() -> Self {
        Self {
            enable_cdp: true,
            cdp_port: 0,
            allow_mcp: true,
            metadata: BTreeMap::new(),
            idle_timeout_secs: 0,
            cdp_gateway_enabled: true,
        }
    }
}

/// Full 7-component Avatar profile.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AvatarProfile {
    pub id: String,
    pub name: String,
    pub dojo: String,
    pub tags: Vec<String>,
    pub notes: String,
    pub preset: PresetKind,
    pub kernel: KernelComponent,
    pub home: HomeComponent,
    pub network: NetworkComponent,
    pub identity: IdentityComponent,
    pub extensions: ExtensionComponent,
    pub window: WindowComponent,
    pub access: AccessComponent,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Default for AvatarProfile {
    fn default() -> Self {
        let now = Utc::now();
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: "新化身".to_string(),
            dojo: "默认道场".to_string(),
            tags: Vec::new(),
            notes: String::new(),
            preset: PresetKind::Custom,
            kernel: KernelComponent::default(),
            home: HomeComponent::default(),
            network: NetworkComponent::default(),
            identity: IdentityComponent::default(),
            extensions: ExtensionComponent::default(),
            window: WindowComponent::default(),
            access: AccessComponent::default(),
            created_at: now,
            updated_at: now,
        }
    }
}

impl AvatarProfile {
    /// Returns true when the runtime should auto-spin the per-avatar local loopback micro-proxy.
    pub fn needs_local_proxy(&self) -> bool {
        self.network.needs_local_proxy()
    }
}

/// Which components to include when deconstructing, swapping, cloning, or packing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentKind {
    Kernel,
    Home,
    Network,
    Identity,
    Extensions,
    Window,
    Access,
    Cookies,
    Bookmarks,
    Storage,
}

/// Live running state of an avatar (ephemeral, never persisted as stale truth).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AvatarRuntimeState {
    pub avatar_id: String,
    pub running: bool,
    pub suspended: bool,
    pub pid: Option<u32>,
    pub cdp_port: Option<u16>,
    pub cdp_ws_url: Option<String>,
    pub local_proxy_port: Option<u16>,
    pub started_at: Option<DateTime<Utc>>,
    pub memory_mb: Option<f64>,
    pub process_count: Option<u32>,
    pub effective_tier: PossessionTier,
}

/// Honest kernel capability matrix.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilityMatrix {
    pub kind: KernelKind,
    pub isolated_profile: bool,
    pub headless: bool,
    pub cdp_full_control: bool,
    #[serde(default)]
    pub webdriver_bidi: bool,
    pub proxy_per_avatar: bool,
    pub ua_and_client_hints: bool,
    pub extensions_unpacked: bool,
    pub js_identity_shield: bool,
    pub tier2_hook: bool,
    pub semantic_snapshot: bool,
    pub notes: String,
}

/// Discovered or registered browser kernel on disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KernelRecord {
    pub id: String,
    pub name: String,
    pub kind: KernelKind,
    pub source: String, // "playwright" | "system" | "portable" | "custom"
    pub version: String,
    pub executable_path: String,
    pub install_dir: String,
    pub recipe_id: Option<String>,
    pub verified: bool,
    pub capabilities: CapabilityMatrix,
}

/// Adapter recipe for taking over installed, portable, dual-core, Electron/CEF, or regional browsers.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AdapterRecipe {
    pub id: String,
    pub name: String,
    pub kernel_kind: KernelKind,
    pub description: String,
    pub verification_status: String, // "verified" | "experimental"
    pub detect_exe_names: Vec<String>,
    pub default_install_paths: Vec<String>,
    pub user_data_dir_flag: Option<String>,
    pub cdp_port_flag: Option<String>,
    pub proxy_flag: Option<String>,
    pub ua_flag: Option<String>,
    pub extra_args: Vec<String>,
    pub isolate_env_dirs: bool,
    pub recommend_local_proxy: bool,
    pub recommend_tier2_hook: bool,
    pub associated_schemes: Vec<String>,
    pub default_mobile_ua: Option<String>,
    pub notes: String,
    #[serde(default)]
    pub is_custom: bool,
    /// `"universal"` | `"mainstream"` | `"domestic"` | `"custom"`
    #[serde(default)]
    pub category: String,
}

impl Default for AdapterRecipe {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            kernel_kind: KernelKind::ExternalChromium,
            description: String::new(),
            verification_status: "experimental".to_string(),
            detect_exe_names: Vec::new(),
            default_install_paths: Vec::new(),
            user_data_dir_flag: Some("--user-data-dir".to_string()),
            cdp_port_flag: Some("--remote-debugging-port".to_string()),
            proxy_flag: Some("--proxy-server".to_string()),
            ua_flag: Some("--user-agent".to_string()),
            extra_args: Vec::new(),
            isolate_env_dirs: false,
            recommend_local_proxy: false,
            recommend_tier2_hook: false,
            associated_schemes: Vec::new(),
            default_mobile_ua: None,
            notes: String::new(),
            is_custom: false,
            category: String::new(),
        }
    }
}

/// Protocol / URL routing rule ("which browser avatar opens this link?").
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProtocolRouteRule {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub priority: i32,
    /// Scheme match (`http`, `https`, `*`).
    pub scheme: String,
    /// Host glob/substring match (`*example.com*`, `*`).
    pub host_pattern: String,
    /// Path prefix or `*`.
    pub path_pattern: String,
    /// Action: `avatar` (route to `target_avatar_id`) or `ask` (prompt user chooser).
    pub action: String,
    pub target_avatar_id: Option<String>,
    /// Auto-launch the avatar if not running.
    pub auto_launch: bool,
}

impl Default for ProtocolRouteRule {
    fn default() -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: String::new(),
            enabled: true,
            priority: 100,
            scheme: "*".to_string(),
            host_pattern: "*".to_string(),
            path_pattern: "*".to_string(),
            action: "avatar".to_string(),
            target_avatar_id: None,
            auto_launch: true,
        }
    }
}

/// Semantic snapshot metadata (Freeze / Thaw).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotMeta {
    pub id: String,
    pub avatar_id: String,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub snapshot_dir: String,
    pub tab_count: usize,
    pub cookie_count: usize,
    pub storage_origins: usize,
    pub includes_profile_files: bool,
    pub manifest_sha256: String,
    pub notes: String,
}

/// Captured semantic state of a browser session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SemanticState {
    pub captured_at: Option<DateTime<Utc>>,
    pub tabs: Vec<CapturedTab>,
    pub cookies: Vec<serde_json::Value>,
    pub storage: Vec<OriginStorage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapturedTab {
    pub url: String,
    pub title: String,
    pub scroll_x: f64,
    pub scroll_y: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OriginStorage {
    pub origin: String,
    pub local_storage: BTreeMap<String, String>,
    pub session_storage: BTreeMap<String, String>,
}

/// Scheduled cycle task (轮回).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ScheduleRule {
    pub id: String,
    pub avatar_id: String,
    pub name: String,
    /// `launch` | `stop` | `restart` | `snapshot`
    pub action: String,
    pub interval_minutes: u32,
    pub enabled: bool,
    pub last_run_at: Option<DateTime<Utc>>,
}

impl Default for ScheduleRule {
    fn default() -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            avatar_id: String::new(),
            name: String::new(),
            action: "restart".to_string(),
            interval_minutes: 60,
            enabled: false,
            last_run_at: None,
        }
    }
}

/// Audit journal entry (行迹).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JournalEntry {
    pub id: i64,
    pub timestamp: DateTime<Utc>,
    pub event: String,
    pub avatar_id: Option<String>,
    pub summary: String,
    pub detail: String,
}

/// Deconstructed profile inventory (from an existing/taken-over browser directory).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileInspection {
    pub source_dir: String,
    pub detected_kind: KernelKind,
    pub has_cookies_db: bool,
    pub has_bookmarks: bool,
    pub bookmark_count: usize,
    pub has_preferences: bool,
    pub has_local_state: bool,
    pub has_abe_key: bool,
    pub extension_ids: Vec<String>,
    pub cache_bytes: u64,
    pub total_bytes: u64,
}

/// Flattened bookmark item from Chromium `Default/Bookmarks` or Netscape HTML.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct BookmarkItem {
    pub id: String,
    pub folder: String,
    pub name: String,
    pub url: String,
    pub date_added: Option<String>,
}

impl Default for BookmarkItem {
    fn default() -> Self {
        Self {
            id: String::new(),
            folder: "bookmark_bar".to_string(),
            name: String::new(),
            url: String::new(),
            date_added: None,
        }
    }
}

/// Browsing history record read safely from a non-locking copy of Chromium `Default/History`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct HistoryEntry {
    pub id: i64,
    pub url: String,
    pub title: String,
    pub visit_count: i64,
    pub last_visit_time: Option<String>,
    pub domain: String,
}

impl Default for HistoryEntry {
    fn default() -> Self {
        Self {
            id: 0,
            url: String::new(),
            title: String::new(),
            visit_count: 0,
            last_visit_time: None,
            domain: String::new(),
        }
    }
}

/// Aggregated domain visit statistics for browsing history.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DomainVisitStat {
    pub domain: String,
    pub total_visits: i64,
    pub url_count: usize,
}

impl Default for DomainVisitStat {
    fn default() -> Self {
        Self {
            domain: String::new(),
            total_visits: 0,
            url_count: 0,
        }
    }
}

/// Parsed Chrome/Chromium extension manifest summary.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ExtensionManifestInfo {
    pub dir: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub manifest_version: Option<u32>,
    pub permissions: Vec<String>,
    pub valid: bool,
    pub error: Option<String>,
    /// Canonical 32-character Chrome Extension ID (`a`..`p` derived from SHA-256 of DER public key).
    #[serde(default)]
    pub canonical_extension_id: Option<String>,
    /// Source CRX format version (`2` or `3`) when installed from a `.crx` archive.
    #[serde(default)]
    pub crx_version: Option<u32>,
}

impl Default for ExtensionManifestInfo {
    fn default() -> Self {
        Self {
            dir: String::new(),
            name: String::new(),
            version: String::new(),
            description: String::new(),
            manifest_version: None,
            permissions: Vec::new(),
            valid: false,
            error: None,
            canonical_extension_id: None,
            crx_version: None,
        }
    }
}

/// Reusable Component Library (积木库) template for identity, network, script, or rewrite rules.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ComponentTemplate {
    pub id: String,
    /// `"identity"` | `"network"` | `"script"` | `"rewrite"`
    pub kind: String,
    pub name: String,
    pub description: String,
    pub builtin: bool,
    pub payload: serde_json::Value,
}

impl Default for ComponentTemplate {
    fn default() -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            kind: "identity".to_string(),
            name: String::new(),
            description: String::new(),
            builtin: false,
            payload: serde_json::Value::Null,
        }
    }
}

/// Cookie difference detail between two semantic snapshots.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct CookieDiffItem {
    pub name: String,
    pub domain: String,
    pub path: String,
    pub old_value: Option<String>,
    pub new_value: Option<String>,
}

/// Structured diff between two semantic snapshots (tabs, cookies, storage origins).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SnapshotDiff {
    pub snapshot_a_id: String,
    pub snapshot_b_id: String,
    pub tabs_added: Vec<CapturedTab>,
    pub tabs_removed: Vec<CapturedTab>,
    pub cookies_added: Vec<CookieDiffItem>,
    pub cookies_removed: Vec<CookieDiffItem>,
    pub cookies_modified: Vec<CookieDiffItem>,
    pub storage_origins_added: Vec<String>,
    pub storage_origins_removed: Vec<String>,
}

/// Per-field verification outcome returned by `verify_identity`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct IdentityCheckItem {
    pub field: String,
    pub expected: Option<String>,
    pub actual: Option<String>,
    /// `"PASS"` | `"DIFF"` | `"SKIP"`
    pub status: String,
    pub detail: Option<String>,
}

impl Default for IdentityCheckItem {
    fn default() -> Self {
        Self {
            field: String::new(),
            expected: None,
            actual: None,
            status: "SKIP".to_string(),
            detail: None,
        }
    }
}

/// Full live identity verification report produced by probing an active CDP page.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct IdentityVerificationReport {
    pub checked_at: Option<DateTime<Utc>>,
    pub all_passed: bool,
    pub passed: usize,
    pub diff: usize,
    pub skipped: usize,
    pub items: Vec<IdentityCheckItem>,
    pub raw_probe: serde_json::Value,
}

/// Interactive DOM element captured for AI-Agent structured page perception & ref-based action.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DomInteractiveNode {
    pub ref_id: String,
    pub tag: String,
    pub role: String,
    pub text: String,
    pub placeholder: String,
    pub href: String,
    pub cx: f64,
    pub cy: f64,
    pub width: f64,
    pub height: f64,
}

/// Compact AI-Agent DOM snapshot (URL, title, text excerpt capped at 4000 chars, interactive nodes).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DomPageSnapshot {
    pub url: String,
    pub title: String,
    pub text_excerpt: String,
    pub total_interactive: usize,
    pub nodes: Vec<DomInteractiveNode>,
}

/// Persisted external protocol/URL link awaiting user avatar selection.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PendingLinkRecord {
    pub id: String,
    pub url: String,
    pub matched_rule_name: String,
    pub created_at: DateTime<Utc>,
}

impl Default for PendingLinkRecord {
    fn default() -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            url: String::new(),
            matched_rule_name: String::new(),
            created_at: Utc::now(),
        }
    }
}

/// Read-only binary & folder probe result for universal browser takeover.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserBinaryProbe {
    pub input_path: String,
    pub executable_path: String,
    /// `"chromium"` | `"dualcore_chromium"` | `"electron_cef"` | `"gecko"` | `"webkit"` | `"unknown"`
    pub engine_family: String,
    pub detected_markers: Vec<String>,
    pub matched_recipe_id: Option<String>,
    pub synthesized_recipe: AdapterRecipe,
    pub supports_cdp_likely: bool,
    pub supports_extensions_likely: bool,
    pub recommend_env_isolation: bool,
    pub notes: String,
}

impl Default for BrowserBinaryProbe {
    fn default() -> Self {
        Self {
            input_path: String::new(),
            executable_path: String::new(),
            engine_family: "unknown".to_string(),
            detected_markers: Vec::new(),
            matched_recipe_id: None,
            synthesized_recipe: AdapterRecipe::default(),
            supports_cdp_likely: false,
            supports_extensions_likely: false,
            recommend_env_isolation: false,
            notes: String::new(),
        }
    }
}

/// Reusable mobile User-Agent + viewport emulation preset.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MobileUaPreset {
    pub id: String,
    pub name: String,
    pub user_agent: String,
    pub platform: String,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub device_scale_factor: f64,
}

impl Default for MobileUaPreset {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            user_agent: String::new(),
            platform: "Linux armv8l".to_string(),
            viewport_width: 390,
            viewport_height: 844,
            device_scale_factor: 3.0,
        }
    }
}

/// A single recorded Pumen command step for deterministic zero-token replay.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ScriptStep {
    pub command: String,
    pub params: serde_json::Value,
    pub note: Option<String>,
    pub recorded_at: String,
}

impl Default for ScriptStep {
    fn default() -> Self {
        Self {
            command: String::new(),
            params: serde_json::json!({}),
            note: None,
            recorded_at: Utc::now().to_rfc3339(),
        }
    }
}

/// Recorded agent automation script for deterministic token-free replay & export.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RecordedScript {
    pub id: String,
    pub name: String,
    pub description: String,
    pub avatar_id: Option<String>,
    pub steps: Vec<ScriptStep>,
    pub read_only_safe: bool,
    pub created_at: String,
    pub updated_at: String,
}

impl Default for RecordedScript {
    fn default() -> Self {
        let now = Utc::now().to_rfc3339();
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: String::new(),
            description: String::new(),
            avatar_id: None,
            steps: Vec::new(),
            read_only_safe: true,
            created_at: now.clone(),
            updated_at: now,
        }
    }
}

/// Single diagnostic check item emitted by the Avalokite environment/runtime doctor.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DoctorCheckItem {
    pub id: String,
    pub category: String,
    pub status: String,
    pub summary: String,
    pub detail: Option<String>,
}

impl Default for DoctorCheckItem {
    fn default() -> Self {
        Self {
            id: String::new(),
            category: String::new(),
            status: "ok".to_string(),
            summary: String::new(),
            detail: None,
        }
    }
}

/// Aggregated environment and runtime health report.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DoctorReport {
    pub ok: bool,
    pub version: String,
    pub platform: String,
    pub checked_at: String,
    pub checks: Vec<DoctorCheckItem>,
}

impl Default for DoctorReport {
    fn default() -> Self {
        Self {
            ok: true,
            version: crate::APP_VERSION.to_string(),
            platform: std::env::consts::OS.to_string(),
            checked_at: Utc::now().to_rfc3339(),
            checks: Vec::new(),
        }
    }
}
