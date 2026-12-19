//! `avk` — Full-spectrum CLI for the Avalokite (观世音) multi-avatar browser hypervisor.
//!
//! Talks either directly to local `AvalokiteRuntime` or to a running loopback Pumen HTTP
//! daemon (`--server http://127.0.0.1:17890`).
//!
//! Exit codes:
//!   0 = success
//!   1 = runtime or Pumen command error
//!   2 = invalid CLI arguments / input validation error

use avk_core::deconstruct::HomeSliceKind;
use avk_core::model::{AvatarProfile, ComponentKind, PresetKind, ProtocolRouteRule, RewriteRule};
use avk_core::prefs::ChromiumPrefsPatch;
use avk_core::pumen::{PermissionTier, PumenRequest, PumenResponse};
use avk_core::{APP_VERSION, DEFAULT_PUMEN_PORT};
use avk_mcp::{
    parse_loopback_http_url, post_pumen_http, post_pumen_http_detailed, tier_label, HttpClientError,
};
use avk_runtime::pumen_bus::{execute_pumen, start_pumen_http_server};
use avk_runtime::AvalokiteRuntime;
use base64::Engine;
use clap::{ArgAction, Parser, Subcommand, ValueEnum};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "avk",
    version = APP_VERSION,
    about = "Avalokite (观世音) multi-avatar browser hypervisor CLI"
)]
struct Cli {
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,

    /// Connect to a running loopback Pumen HTTP daemon (e.g. http://127.0.0.1:17890).
    #[arg(long, global = true, value_name = "URL")]
    server: Option<String>,

    /// Override Avalokite local data directory when running without --server.
    #[arg(long, global = true, value_name = "PATH")]
    data_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum DaemonTierArg {
    #[value(name = "full_admin", aliases = ["admin", "full-admin"])]
    FullAdmin,
    #[value(name = "manage")]
    Manage,
    #[value(name = "readonly", aliases = ["read_only", "read-only"])]
    ReadOnly,
}

impl From<DaemonTierArg> for PermissionTier {
    fn from(v: DaemonTierArg) -> Self {
        match v {
            DaemonTierArg::FullAdmin => PermissionTier::FullAdmin,
            DaemonTierArg::Manage => PermissionTier::Manage,
            DaemonTierArg::ReadOnly => PermissionTier::ReadOnly,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum PresetArg {
    #[value(name = "headless")]
    Headless,
    #[value(name = "agent_headed", alias = "agent-headed")]
    AgentHeaded,
    #[value(name = "bare_chromium", alias = "bare-chromium")]
    BareChromium,
    #[value(name = "game_wasm", alias = "game-wasm")]
    GameWasm,
}

impl From<PresetArg> for PresetKind {
    fn from(v: PresetArg) -> Self {
        match v {
            PresetArg::Headless => PresetKind::Headless,
            PresetArg::AgentHeaded => PresetKind::AgentHeaded,
            PresetArg::BareChromium => PresetKind::BareChromium,
            PresetArg::GameWasm => PresetKind::GameWasm,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum InstallTargetArg {
    All,
    Chromium,
    Firefox,
    Webkit,
}

impl InstallTargetArg {
    fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Chromium => "chromium",
            Self::Firefox => "firefox",
            Self::Webkit => "webkit",
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum StorageKindArg {
    Local,
    Session,
}

impl StorageKindArg {
    fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Session => "session",
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum WindowArrangeArg {
    Tile,
    Cascade,
    Minimize,
    Restore,
    Focus,
}

impl WindowArrangeArg {
    fn as_str(self) -> &'static str {
        match self {
            Self::Tile => "tile",
            Self::Cascade => "cascade",
            Self::Minimize => "minimize",
            Self::Restore => "restore",
            Self::Focus => "focus",
        }
    }
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Check Avalokite runtime or daemon health.
    Ping,

    /// Run offline environment, SQLite storage, kernel discovery, and runtime diagnostics.
    Doctor,

    /// List names (never values) of AVK_* environment variables available for secret placeholders.
    EnvKeys,

    /// Inspect single-port loopback CDP Gateway endpoints (/cdp/<avatar_id>/...).
    Gateway {
        #[command(subcommand)]
        action: GatewayCmd,
    },

    /// Record, manage, export (JS/Python), and deterministically replay automation scripts.
    Script {
        #[command(subcommand)]
        action: ScriptCmd,
    },

    /// Start the loopback Pumen HTTP command server on 127.0.0.1:<port>.
    Daemon {
        /// Loopback TCP port to listen on (0 = ephemeral).
        #[arg(long, default_value_t = DEFAULT_PUMEN_PORT)]
        port: u16,

        /// Maximum granted permission tier for HTTP requests.
        #[arg(long, value_enum, default_value_t = DaemonTierArg::FullAdmin)]
        tier: DaemonTierArg,
    },

    /// Manage browser avatars (CRUD, presets, clone, component swap, launch/stop).
    Avatar {
        #[command(subcommand)]
        action: AvatarCmd,
    },

    /// Inspect browser kernels, capability matrix, and Playwright install commands.
    Kernel {
        #[command(subcommand)]
        action: KernelCmd,
    },

    /// Take over external, installed, portable, or domestic browser profiles.
    Takeover {
        #[command(subcommand)]
        action: TakeoverCmd,
    },

    /// Manage built-in and custom browser takeover adapter recipes and mobile UA presets.
    Recipe {
        #[command(subcommand)]
        action: RecipeCmd,
    },

    /// Manage live browser tabs via CDP.
    Tab {
        #[command(subcommand)]
        action: TabCmd,
    },

    /// Inspect or modify live browser cookies via CDP (including Netscape cookies.txt I/O).
    Cookie {
        #[command(subcommand)]
        action: CookieCmd,
    },

    /// Read, add, delete, merge, and export/import Chromium bookmarks.
    Bookmark {
        #[command(subcommand)]
        action: BookmarkCmd,
    },

    /// Read browsing history safely from a non-locking copy of Chromium History SQLite DB.
    History {
        /// Avatar ID.
        id: String,
        /// Optional case-insensitive URL/title substring filter.
        #[arg(long)]
        query: Option<String>,
        /// Maximum number of history entries to return.
        #[arg(long, default_value_t = 200)]
        limit: usize,
    },

    /// Inspect unpacked and profile-installed browser extensions.
    Extension {
        #[command(subcommand)]
        action: ExtensionCmd,
    },

    /// Manage reusable Component Library templates (identity, network, script, rewrite).
    Library {
        #[command(subcommand)]
        action: LibraryCmd,
    },

    /// Verify live browser identity governance against configured Avatar identity.
    Identity {
        #[command(subcommand)]
        action: IdentityCmd,
    },

    /// AI-Agent structured DOM snapshot and ref-based non-stealing browser actions.
    Agent {
        #[command(subcommand)]
        action: AgentCmd,
    },

    /// Inspect or modify localStorage / sessionStorage via CDP.
    Storage {
        #[command(subcommand)]
        action: StorageCmd,
    },

    /// Offline Chromium Default/Preferences surgery (read & atomic patch).
    Prefs {
        #[command(subcommand)]
        action: PrefsCmd,
    },

    /// Physical browser profile deconstruction & selective slice transplant.
    Home {
        #[command(subcommand)]
        action: HomeCmd,
    },

    /// Inspect or clear live browser HTTP cache and Cache Storage via CDP.
    Cache {
        #[command(subcommand)]
        action: CacheCmd,
    },

    /// Inspect live IndexedDB databases and object stores via CDP.
    Indexeddb {
        #[command(subcommand)]
        action: IndexeddbCmd,
    },

    /// Network capture & HAR 1.2 export.
    Network {
        #[command(subcommand)]
        action: NetworkCmd,
    },

    /// High-level page controls (PDF export, wait-for, scroll, media emulation, semantic tree, state, markdown).
    Page {
        #[command(subcommand)]
        action: PageCmd,
    },

    /// Browserless fast HTTP/HTTPS fetch and stateful cookie-jar sessions.
    Fast {
        #[command(subcommand)]
        action: FastCmd,
    },

    /// WebDriver BiDi status inspection and raw BiDi command dispatch.
    Bidi {
        #[command(subcommand)]
        action: BidiCmd,
    },

    /// Control per-avatar loopback micro-proxy seclusion, rules, EasyList, rate limiting, virtual hosts, and traffic logs.
    Proxy {
        #[command(subcommand)]
        action: ProxyCmd,
    },

    /// Freeze, list, restore, and delete semantic + profile snapshots.
    Snapshot {
        #[command(subcommand)]
        action: SnapshotCmd,
    },

    /// Export or import encrypted/plain Fajuan (.avpack) avatar packages.
    Pack {
        #[command(subcommand)]
        action: PackCmd,
    },

    /// Agent visual/input controls and low-level process/memory/DOM debugging.
    Debug {
        #[command(subcommand)]
        action: DebugCmd,
    },

    /// Manage URL / custom-scheme protocol routing rules.
    Route {
        #[command(subcommand)]
        action: RouteCmd,
    },

    /// Dispatch a URL through protocol routing rules (prefers running daemon on 127.0.0.1:17890).
    Dispatch {
        /// URL or custom-scheme link to dispatch.
        url: String,

        /// Force routing to a specific avatar ID.
        #[arg(long, value_name = "ID")]
        avatar: Option<String>,
    },

    /// Inspect or register Windows HKCU protocol scheme handlers.
    Protocol {
        #[command(subcommand)]
        action: ProtocolCmd,
    },

    /// List or arrange live managed avatar browser windows.
    Window {
        #[command(subcommand)]
        action: WindowCmd,
    },

    /// Escape hatch: send any raw Pumen command with JSON params.
    Raw {
        /// Exact Pumen command name (e.g. avatar.list, journal.list).
        command: String,

        /// JSON object string passed as Pumen params.
        #[arg(long, default_value = "{}", value_name = "JSON")]
        params_json: String,
    },
}

#[derive(Debug, Subcommand)]
enum AvatarCmd {
    /// List all configured avatars and live runtime states.
    List,

    /// Show full JSON profile for a single avatar.
    Get { id: String },

    /// Create a new avatar from one of the 4 official presets.
    CreatePreset {
        name: String,
        #[arg(long, value_enum)]
        preset: PresetArg,
    },

    /// Batch-create N avatars from a preset.
    BatchCreate {
        prefix: String,
        #[arg(long)]
        count: usize,
        #[arg(long, value_enum)]
        preset: PresetArg,
        #[arg(long)]
        dojo: Option<String>,
    },

    /// Clone an existing avatar into a fresh isolated copy.
    Clone {
        id: String,
        #[arg(long)]
        name: Option<String>,
        /// Skip copying user-data files on disk.
        #[arg(long)]
        no_copy_files: bool,
    },

    /// Transplant selected components from source avatar into target avatar.
    Swap {
        target_id: String,
        source_id: String,
        /// Comma-separated component kinds (kernel,home,network,identity,extensions,window,access,cookies,bookmarks,storage).
        #[arg(long, required = true, value_delimiter = ',')]
        components: Vec<String>,
    },

    /// Launch an avatar browser instance.
    Launch { id: String },

    /// Stop a running avatar browser instance.
    Stop { id: String },

    /// Stop all running avatar browser instances.
    StopAll,

    /// Batch-clone a source avatar N times (1..=20) with isolated data dirs.
    BatchClone {
        source_avatar_id: String,
        #[arg(long)]
        count: usize,
        #[arg(long)]
        name_prefix: Option<String>,
        /// Skip copying user-data files into the clones.
        #[arg(long)]
        no_copy_data: bool,
    },

    /// Launch multiple avatars by ID (space- or comma-separated).
    BatchLaunch {
        #[arg(required = true, value_delimiter = ',')]
        avatar_ids: Vec<String>,
    },

    /// Stop multiple avatars by ID (space- or comma-separated).
    BatchStop {
        #[arg(required = true, value_delimiter = ',')]
        avatar_ids: Vec<String>,
    },

    /// Apply a Component Library template across multiple avatars.
    BatchApplyLibrary {
        template_id: String,
        #[arg(long, required = true, value_delimiter = ',')]
        avatars: Vec<String>,
    },

    /// Delete an avatar profile (recycles data dir unless --keep-data is set).
    Delete {
        id: String,
        /// Preserve the avatar's user-data directory on disk.
        #[arg(long)]
        keep_data: bool,
    },
}

#[derive(Debug, Subcommand)]
enum KernelCmd {
    /// List all discovered Playwright, system, and registered browser kernels.
    List,

    /// Show honest capability matrix across kernel kinds.
    Matrix,

    /// Print the Playwright browser kernel install command for this workspace.
    InstallHint {
        #[arg(long, value_enum, default_value_t = InstallTargetArg::All)]
        target: InstallTargetArg,
    },

    /// Start an async Playwright kernel installation task into the workspace kernels directory.
    Install {
        #[arg(value_enum)]
        target: InstallTargetArg,
        /// Optional HTTP/HTTPS proxy URL passed to the Playwright downloader.
        #[arg(long)]
        proxy: Option<String>,
    },

    /// Inspect running or finished kernel installation tasks and log tails.
    InstallStatus {
        /// Optional specific task ID to query.
        #[arg(long)]
        task_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum TakeoverCmd {
    /// List built-in and custom browser takeover adapter recipes.
    Recipes,

    /// Auto-discover existing installed desktop browser profiles (Chrome, Edge, Firefox) read-only.
    DiscoverProfiles,

    /// Inspect an external browser profile directory.
    Inspect { dir: String },

    /// Strictly read-only static probe of any browser .exe or portable folder to detect engine family & synthesize a recipe.
    ProbeBinary { path: String },

    /// Safe ~4-second isolated temp-dir live takeover probe (verifies launch, loopback CDP, and UA override).
    LiveProbe {
        executable_path: String,
        /// Redirect LOCALAPPDATA/APPDATA/TEMP into the ephemeral probe directory.
        #[arg(long)]
        isolate_env_dirs: bool,
    },

    /// Create a managed takeover avatar from an external executable and recipe.
    Create {
        name: String,
        #[arg(long)]
        exe: String,
        #[arg(long)]
        recipe: String,
        #[arg(long)]
        source_dir: Option<String>,
        /// Optional comma-separated components to copy from --source-dir.
        #[arg(long, value_delimiter = ',')]
        copy_components: Vec<String>,
        /// Enable mobile UA and viewport emulation.
        #[arg(long)]
        mobile: bool,
    },
}

#[derive(Debug, Subcommand)]
enum RecipeCmd {
    /// List all built-in and custom browser takeover adapter recipes.
    List,

    /// Create or update a custom AdapterRecipe from a raw JSON string or JSON file path.
    Upsert {
        /// Raw AdapterRecipe JSON string or path to a JSON file.
        recipe_json_or_file: String,
    },

    /// Delete a custom browser takeover adapter recipe by ID.
    Delete { id: String },

    /// List reusable mobile User-Agent and viewport emulation presets.
    MobileUas,
}

#[derive(Debug, Subcommand)]
enum TabCmd {
    /// List open tabs of a running avatar.
    List { id: String },
    /// Open a new tab at URL inside a running avatar.
    Open { id: String, url: String },
    /// Close a specific tab ID inside a running avatar.
    Close { id: String, tab_id: String },
    /// Navigate a running avatar tab to URL.
    Navigate {
        id: String,
        url: String,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Bring a specific browser tab target to the foreground via CDP.
    Activate { avatar_id: String, tab_id: String },
}

#[derive(Debug, Subcommand)]
enum CookieCmd {
    /// List all live cookies of a running avatar.
    List { id: String },
    /// Set a cookie inside a running avatar.
    Set {
        id: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        value: String,
        #[arg(long)]
        domain: String,
        #[arg(long)]
        url: Option<String>,
        #[arg(long)]
        path: Option<String>,
        #[arg(long)]
        secure: bool,
        #[arg(long)]
        http_only: bool,
    },
    /// Delete a cookie by name (and optional domain/url) inside a running avatar.
    Delete {
        id: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        domain: Option<String>,
        #[arg(long)]
        url: Option<String>,
    },
    /// Export all live cookies from a running avatar in Netscape cookies.txt format.
    ExportNetscape { id: String },
    /// Import cookies from a Netscape cookies.txt file into a running avatar via CDP.
    ImportNetscape { id: String, file: PathBuf },
}

#[derive(Debug, Subcommand)]
enum BookmarkCmd {
    /// List flattened bookmarks stored in an avatar profile.
    List { id: String },
    /// Add a bookmark to an avatar profile.
    Add {
        id: String,
        name: String,
        url: String,
        #[arg(long, default_value = "bookmark_bar")]
        folder: String,
    },
    /// Delete bookmarks matching URL from an avatar profile.
    Delete { id: String, url: String },
    /// Merge bookmarks from another Chromium profile directory with URL deduplication.
    Merge { id: String, source_dir: String },
    /// Export an avatar's bookmarks as Netscape Bookmark HTML.
    ExportHtml { id: String },
    /// Import Netscape Bookmark HTML (file path or raw HTML string) into an avatar profile.
    ImportHtml { id: String, html_or_file: String },
}

#[derive(Debug, Subcommand)]
enum ExtensionCmd {
    /// List unpacked and profile-installed extensions configured on an avatar.
    List { id: String },
    /// Inspect a single extension directory containing manifest.json.
    Inspect { dir: String },
    /// Install a .crx (CRX2/CRX3) or .zip extension archive into an avatar's isolated extensions folder.
    InstallArchive {
        avatar_id: String,
        archive_path: String,
    },
}

#[derive(Debug, Subcommand)]
enum LibraryCmd {
    /// List built-in and custom Component Library templates.
    List {
        #[arg(long)]
        kind: Option<String>,
    },
    /// Apply a Component Library template onto an avatar profile.
    Apply {
        avatar_id: String,
        template_id: String,
    },
    /// Delete a custom Component Library template by ID.
    Delete { id: String },
}

#[derive(Debug, Subcommand)]
enum IdentityCmd {
    /// Verify live browser identity properties against an avatar's configured IdentityComponent.
    Verify {
        id: String,
        #[arg(long)]
        tab_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum AgentCmd {
    /// Capture a compact AI-Agent structured DOM snapshot with data-avk-ref handles.
    Dom {
        id: String,
        #[arg(long)]
        tab_id: Option<String>,
        #[arg(long, default_value_t = 120)]
        max_nodes: usize,
    },
    /// Perform a non-stealing CDP action on an element by data-avk-ref or CSS selector.
    Act {
        id: String,
        target: String,
        action: String,
        #[arg(long)]
        text: Option<String>,
        #[arg(long)]
        value: Option<String>,
        #[arg(long, value_delimiter = ',')]
        files: Vec<String>,
        #[arg(long)]
        smooth: bool,
        #[arg(long)]
        wait_actionable: bool,
        #[arg(long)]
        timeout_ms: Option<u64>,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Dispatch non-stealing CDP mouse-wheel scroll events with optional smooth pacing.
    ScrollWheel {
        avatar_id: String,
        #[arg(long)]
        x: Option<f64>,
        #[arg(long)]
        y: Option<f64>,
        #[arg(long)]
        delta_x: Option<f64>,
        #[arg(long)]
        delta_y: Option<f64>,
        #[arg(long, action = ArgAction::Set)]
        smooth: Option<bool>,
        #[arg(long)]
        tab_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum StorageCmd {
    /// Read localStorage and sessionStorage of the active page.
    Get {
        id: String,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Set a key/value item in localStorage or sessionStorage.
    Set {
        id: String,
        #[arg(long)]
        key: String,
        #[arg(long)]
        value: String,
        #[arg(long, value_enum, default_value_t = StorageKindArg::Local)]
        kind: StorageKindArg,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Granularly clear cookies, HTTP cache, and/or origin storage on a running avatar via CDP.
    ClearData {
        avatar_id: String,
        /// Clear browser cookies (default: true when no target flag is specified).
        #[arg(long)]
        cookies: bool,
        /// Clear browser HTTP cache (default: true when no target flag is specified).
        #[arg(long)]
        cache: bool,
        /// Clear origin storage (localStorage, sessionStorage, IndexedDB, Cache Storage, Service Workers).
        #[arg(long)]
        storage: bool,
        /// Optional origin override for storage clearing (defaults to active page origin).
        #[arg(long)]
        origin: Option<String>,
        #[arg(long)]
        tab_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum PrefsCmd {
    /// Read Chromium Default/Preferences summary or a specific dot-separated key path.
    Get {
        avatar_id: String,
        #[arg(long)]
        dot_path: Option<String>,
    },
    /// Atomically patch Chromium Default/Preferences while preserving all unrelated keys.
    Set {
        avatar_id: String,
        #[arg(long)]
        homepage: Option<String>,
        #[arg(long)]
        download_dir: Option<String>,
        #[arg(long, action = ArgAction::Set)]
        spellcheck: Option<bool>,
        #[arg(long, action = ArgAction::Set)]
        do_not_track: Option<bool>,
        #[arg(long)]
        accept_languages: Option<String>,
        #[arg(long, action = ArgAction::Set)]
        autofill: Option<bool>,
        #[arg(long, action = ArgAction::Set)]
        password_manager: Option<bool>,
        #[arg(long, action = ArgAction::Set)]
        translate: Option<bool>,
        /// Custom dot-path override formatted as `dot.path=json_or_string` (repeatable).
        #[arg(long = "set", value_name = "PATH=VAL")]
        custom: Vec<String>,
        /// Raw JSON ChromiumPrefsPatch object (merged before individual flags).
        #[arg(long)]
        patch_json: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum HomeCmd {
    /// Deconstruct an avatar's home directory or an external browser profile directory read-only.
    Deconstruct {
        #[arg(long)]
        avatar: Option<String>,
        #[arg(long)]
        source_dir: Option<String>,
    },
    /// Safely transplant selected physical profile slices into a target avatar without mutating source.
    Transplant {
        target_avatar_id: String,
        #[arg(long)]
        source_avatar: Option<String>,
        #[arg(long)]
        source_dir: Option<String>,
        /// Comma-separated slices (bookmarks,preferences,extensions,local_storage,indexed_db,cache,history,cookies_db).
        #[arg(long, required = true, value_delimiter = ',')]
        slices: Vec<String>,
        /// Allow transplanting into a running avatar with a warning.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Debug, Subcommand)]
enum CacheCmd {
    /// Clear browser HTTP cache via CDP.
    Clear { id: String },
    /// List live Cache Storage caches and entries for an avatar's active origin.
    List {
        avatar_id: String,
        #[arg(long)]
        origin: Option<String>,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Inject or replace a cached HTTP response inside live Cache Storage.
    Put {
        avatar_id: String,
        #[arg(long)]
        cache_name: String,
        #[arg(long)]
        url: String,
        #[arg(long)]
        body: String,
        #[arg(long, default_value_t = 200)]
        status: u16,
        #[arg(long, default_value = "text/plain; charset=utf-8")]
        content_type: String,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Delete a cached URL entry from a named Cache Storage.
    Delete {
        avatar_id: String,
        #[arg(long)]
        cache_name: String,
        #[arg(long)]
        url: String,
        #[arg(long)]
        tab_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum IndexeddbCmd {
    /// List live IndexedDB databases and object stores via CDP.
    List {
        avatar_id: String,
        #[arg(long)]
        origin: Option<String>,
        #[arg(long)]
        tab_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum NetworkCmd {
    /// Export active page navigation and resource timings as HAR 1.2 JSON.
    Har {
        avatar_id: String,
        /// Optional output file path to write the HAR JSON archive.
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        tab_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum PageCmd {
    /// Print the active page to PDF via CDP Page.printToPDF.
    Pdf {
        avatar_id: String,
        /// Optional output file path to decode and save the PDF binary.
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        landscape: bool,
        /// Disable printing CSS background graphics.
        #[arg(long)]
        no_background: bool,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Wait until lifecycle/network state, selector, visible text, URL substring, and/or JS script matches.
    WaitFor {
        avatar_id: String,
        #[arg(long)]
        wait_until: Option<String>,
        #[arg(long)]
        selector: Option<String>,
        #[arg(long)]
        text: Option<String>,
        #[arg(long)]
        url_contains: Option<String>,
        #[arg(long)]
        wait_script: Option<String>,
        #[arg(long, default_value_t = 5000)]
        timeout_ms: u64,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Scroll an element into view or scroll window by absolute (x, y) or relative (delta_x, delta_y).
    Scroll {
        avatar_id: String,
        #[arg(long)]
        x: Option<f64>,
        #[arg(long)]
        y: Option<f64>,
        #[arg(long)]
        delta_x: Option<f64>,
        #[arg(long)]
        delta_y: Option<f64>,
        #[arg(long)]
        selector: Option<String>,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Emulate CSS media type and features (prefers-color-scheme, prefers-reduced-motion).
    EmulateMedia {
        avatar_id: String,
        #[arg(long)]
        media: Option<String>,
        #[arg(long)]
        color_scheme: Option<String>,
        #[arg(long)]
        reduced_motion: Option<String>,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Set isolated per-avatar download directory (and apply live via CDP if running).
    SetDownloadDir {
        avatar_id: String,
        download_path: String,
    },
    /// Extract clean, non-mutating DOM-to-Markdown from the active page.
    Markdown {
        avatar_id: String,
        #[arg(long)]
        strip_mode: Option<String>,
        #[arg(long)]
        selector: Option<String>,
        #[arg(long)]
        max_bytes: Option<usize>,
        #[arg(long)]
        include_frames: bool,
        /// Prefer server-negotiated text/markdown (Accept: text/markdown) when available.
        #[arg(long)]
        prefer_content_negotiation: bool,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Extract a compact LLM-optimized semantic accessibility/DOM tree from the active page.
    SemanticTree {
        avatar_id: String,
        #[arg(long)]
        max_bytes: Option<usize>,
        /// Omit href/action URLs from semantic tree output.
        #[arg(long)]
        no_urls: bool,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Inspect current active page state (URL, title, HTTP status code, readyState).
    State {
        avatar_id: String,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Extract JSON-LD, Microdata, OpenGraph, Twitter Card, and meta tags in one pass.
    StructuredData {
        avatar_id: String,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Capture a forensic read-only offline site mirror with SHA-256 and magic-byte verification.
    Mirror {
        avatar_id: String,
        #[arg(long)]
        out_dir: Option<String>,
        #[arg(long)]
        max_assets: Option<usize>,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Accept/dismiss an active JS dialog or arm handling for upcoming dialogs.
    HandleDialog {
        avatar_id: String,
        #[arg(long, action = ArgAction::Set)]
        accept: Option<bool>,
        #[arg(long)]
        prompt_text: Option<String>,
        #[arg(long)]
        arm_upcoming: bool,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Discover WebMCP tools registered via navigator.modelContext.
    WebmcpList {
        avatar_id: String,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Invoke a page-registered WebMCP tool via navigator.modelContext.
    WebmcpCall {
        avatar_id: String,
        tool_name: String,
        #[arg(long, default_value = "{}")]
        arguments_json: String,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Advance deterministic frozen time/rAF queue via window.__avkPump and optionally reseed PRNG.
    TimePump {
        avatar_id: String,
        #[arg(long)]
        dt_ms: Option<f64>,
        #[arg(long)]
        frames: Option<u32>,
        #[arg(long)]
        reseed: Option<u32>,
        #[arg(long)]
        tab_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum FastCmd {
    /// Browserless fast HTTP/HTTPS fetch with Markdown/structured extraction, SSRF guard, EasyList, and sessions.
    Fetch {
        url: String,
        #[arg(long, value_parser = ["markdown", "structured", "html", "raw"])]
        mode: Option<String>,
        #[arg(long, value_parser = ["clutter", "shell", "none"])]
        strip_mode: Option<String>,
        #[arg(long)]
        max_bytes: Option<usize>,
        /// Disable Accept: text/markdown content negotiation preference.
        #[arg(long)]
        no_prefer_markdown: bool,
        #[arg(long)]
        user_agent: Option<String>,
        /// Optional HTTP/HTTPS proxy URL.
        #[arg(long)]
        proxy: Option<String>,
        /// Allow fetching loopback/RFC1918/private network targets (sets block_private_networks=false).
        #[arg(long)]
        allow_private: bool,
        /// Enable EasyList tracker/ad filtering.
        #[arg(long)]
        easylist: bool,
        /// Optional custom EasyList filter rules.
        #[arg(long, num_args = 1..)]
        easylist_rules: Vec<String>,
        /// Optional cookie-jar session ID for stateful fast fetches.
        #[arg(long)]
        session: Option<String>,
        /// Minimum per-host request spacing in milliseconds.
        #[arg(long)]
        rate_limit_ms: Option<u64>,
        /// Allow invalid/self-signed TLS certificates (testing only).
        #[arg(long)]
        insecure_tls: bool,
        /// Request timeout in milliseconds.
        #[arg(long)]
        timeout_ms: Option<u64>,
    },
    /// List active browserless fast-fetch cookie sessions.
    SessionList,
    /// Clear a specific fast-fetch cookie session (or all sessions when --session is omitted).
    SessionClear {
        #[arg(long)]
        session: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum BidiCmd {
    /// Inspect WebDriver BiDi connection availability and endpoint for a running avatar.
    Status { avatar_id: String },
    /// Dispatch a raw WebDriver BiDi method + JSON params to a running avatar.
    Raw {
        avatar_id: String,
        method: String,
        /// Optional JSON object string passed as WebDriver BiDi params.
        #[arg(long, value_name = "JSON")]
        params: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum ProxyCmd {
    /// Toggle offline Seclusion mode on an avatar's local micro-proxy.
    Seclusion {
        id: String,
        #[arg(long, action = ArgAction::Set)]
        offline: bool,
    },
    /// Show recent HTTP/CONNECT traffic entries captured by an avatar's micro-proxy.
    Traffic {
        id: String,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Clear captured micro-proxy traffic entries for a running avatar.
    ClearTraffic { avatar_id: String },
    /// Configure per-avatar virtual /etc/hosts overrides (`--map host=ip:port` repeatable, or `--clear`).
    HostOverrides {
        avatar_id: String,
        #[arg(long = "map", value_name = "HOST=TARGET")]
        entries: Vec<String>,
        /// Clear all host overrides.
        #[arg(long)]
        clear: bool,
    },
    /// Configure per-avatar wildcard host blocklist (`--hosts a,b` or `--clear`).
    BlockedHosts {
        avatar_id: String,
        #[arg(long, value_delimiter = ',')]
        hosts: Vec<String>,
        /// Clear all blocked host patterns.
        #[arg(long)]
        clear: bool,
    },
    /// Configure simulated proxy latency in milliseconds (0 disables).
    Latency { avatar_id: String, latency_ms: u64 },
    /// Configure resource types to block (e.g. --types image,font,media or --clear).
    ResourceBlock {
        avatar_id: String,
        #[arg(long = "types", value_delimiter = ',')]
        types: Vec<String>,
        /// Clear all blocked resource types.
        #[arg(long)]
        clear: bool,
    },
    /// Configure post-DNS SSRF egress guard (block private/loopback networks and optional custom CIDRs).
    SsrfGuard {
        avatar_id: String,
        #[arg(long, action = ArgAction::Set)]
        block_private: bool,
        #[arg(long = "cidrs", value_delimiter = ',')]
        cidrs: Vec<String>,
    },
    /// Configure EasyList ad/tracker filtering on an avatar's local micro-proxy.
    Easylist {
        avatar_id: String,
        /// Enable EasyList filtering.
        #[arg(long, conflicts_with = "disable", required_unless_present = "disable")]
        enable: bool,
        /// Disable EasyList filtering.
        #[arg(long, conflicts_with = "enable", required_unless_present = "enable")]
        disable: bool,
        /// Custom EasyList filter rules (repeatable or space-separated).
        #[arg(long, num_args = 1..)]
        rules: Vec<String>,
        /// Include built-in tracker blocklist rules.
        #[arg(long)]
        builtin_trackers: bool,
    },
    /// Configure per-host request rate limiting on an avatar's local micro-proxy.
    RateLimit {
        avatar_id: String,
        /// Minimum interval between requests to the same host in milliseconds (0 disables).
        #[arg(long)]
        delay_ms: u64,
        /// Optional token-bucket burst allowance per host.
        #[arg(long)]
        burst: Option<u32>,
    },
    /// Append a programmable rewrite rule to an avatar's micro-proxy ruleset.
    AddRule {
        id: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        pattern: String,
        #[arg(long)]
        ua: Option<String>,
        #[arg(long)]
        replace_body: Option<String>,
        #[arg(long)]
        replace_status: Option<u16>,
        #[arg(long)]
        replace_content_type: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum SnapshotCmd {
    /// Freeze an avatar into a semantic + profile snapshot.
    Freeze {
        id: String,
        #[arg(long)]
        name: Option<String>,
        /// Exclude user-data files on disk (semantic state + config only).
        #[arg(long)]
        no_files: bool,
        #[arg(long, default_value = "")]
        notes: String,
    },
    /// List snapshots (all or filtered by avatar ID).
    List {
        #[arg(long)]
        avatar: Option<String>,
    },
    /// Restore a frozen snapshot into its avatar.
    Restore { snap_id: String },
    /// Delete a snapshot (recycles snapshot directory).
    Delete { snap_id: String },
    /// Compare two persisted semantic snapshots (tabs, cookies, storage origins).
    Diff {
        snapshot_a: String,
        snapshot_b: String,
    },
    /// Capture a live semantic snapshot and immediately suspend the avatar process tree.
    HotFreeze {
        id: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        include_files: bool,
    },
    /// Resume a suspended avatar tree and optionally restore a snapshot.
    HotThaw {
        id: String,
        #[arg(long)]
        snapshot_id: Option<String>,
    },
    /// Compute quantitative 64x40 RGB+luma pixel diff between two screenshot files or base64 strings.
    VisualDiff {
        image_a: String,
        image_b: String,
        #[arg(long)]
        avatar_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum PackCmd {
    /// Export an avatar into a Fajuan (.avpack) archive.
    Export {
        id: String,
        out_path: String,
        #[arg(long)]
        password: Option<String>,
        /// Optional comma-separated component kinds to include.
        #[arg(long, value_delimiter = ',')]
        components: Vec<String>,
        /// Exclude raw home profile files on disk.
        #[arg(long)]
        no_files: bool,
    },
    /// Import a Fajuan (.avpack) archive as a new avatar or into an existing avatar.
    Import {
        pack_path: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long)]
        into: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum DebugCmd {
    /// Capture a screenshot from a running avatar and write it to <out_png>.
    Screenshot {
        id: String,
        out_png: PathBuf,
        #[arg(long, default_value = "png")]
        format: String,
        #[arg(long)]
        quality: Option<u8>,
        #[arg(long)]
        full_page: bool,
        #[arg(long, action = ArgAction::Set)]
        auto_jpeg_fallback: Option<bool>,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Dispatch a non-stealing CDP click at (x, y).
    Click {
        id: String,
        x: f64,
        y: f64,
        #[arg(long, default_value = "left")]
        button: String,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Dispatch non-stealing CDP text typing.
    #[command(name = "type")]
    Type {
        id: String,
        text: String,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Dispatch a non-stealing CDP key event.
    Key {
        id: String,
        key: String,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Evaluate JavaScript expression in a running avatar tab.
    Eval {
        id: String,
        expr: String,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Replace live page HTML (pass raw HTML string or path to an HTML file).
    ReplacePage {
        id: String,
        html_or_file: String,
        #[arg(long)]
        tab_id: Option<String>,
    },
    /// Enumerate live OS process tree of a running avatar.
    Procs { id: String },
    /// Suspend all processes in a running avatar tree.
    Suspend { id: String },
    /// Resume all processes in a suspended avatar tree.
    Resume { id: String },
    /// Inspect loaded DLL modules inside a managed avatar process tree.
    Modules {
        id: String,
        #[arg(long)]
        pid: Option<u32>,
    },
    /// Inspect virtual memory map inside a managed avatar process tree.
    MemoryMap {
        id: String,
        #[arg(long)]
        pid: Option<u32>,
        #[arg(long, default_value_t = 64)]
        limit: usize,
    },
    /// Read a memory preview at hex address inside a managed avatar process tree.
    ReadMemory {
        id: String,
        hex_addr: String,
        #[arg(long, default_value_t = 256)]
        size: usize,
        #[arg(long)]
        pid: Option<u32>,
    },
    /// Perform a bounded read-only ASCII or hex pattern search inside a managed avatar process tree.
    SearchMemory {
        id: String,
        query: String,
        /// Treat query as hex byte sequence instead of ASCII string.
        #[arg(long)]
        hex: bool,
        #[arg(long)]
        pid: Option<u32>,
        #[arg(long, default_value_t = 32)]
        max_matches: usize,
    },
    /// Collect live OS process tree resource metrics (threads, working set MB, private MB).
    Metrics { avatar_id: String },
    /// Extract printable ASCII and UTF-16LE strings inside a managed avatar process tree (FullAdmin).
    ExtractStrings {
        avatar_id: String,
        #[arg(long)]
        pid: Option<u32>,
        #[arg(long, default_value_t = 6)]
        min_len: usize,
        #[arg(long, default_value_t = 100)]
        max_results: usize,
    },
    /// Toggle the Shadow-DOM-isolated M3 In-Page Floating DevTools overlay in a running avatar tab.
    InpageDevtools {
        avatar_id: String,
        #[arg(long, action = ArgAction::Set)]
        enable: Option<bool>,
        #[arg(long)]
        persist: bool,
        #[arg(long)]
        tab_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum GatewayCmd {
    /// List single-port loopback CDP Gateway endpoints (/cdp/<avatar_id>/...) for running avatars.
    Endpoints {
        #[arg(long)]
        avatar_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum ScriptCmd {
    /// Start recording Pumen actions into a deterministic replay script.
    RecordStart {
        #[arg(long)]
        avatar_id: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        description: Option<String>,
    },
    /// Stop recording, reverse-scrub $AVK_* secrets, and optionally save to SQLite.
    RecordStop {
        #[arg(long, action = ArgAction::Set)]
        save: Option<bool>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        description: Option<String>,
    },
    /// List saved deterministic replay scripts.
    List,
    /// Delete a saved script by ID.
    Delete { id: String },
    /// Export a saved script as standalone zero-dependency Node.js (ESM) or Python 3.
    Export {
        id: String,
        #[arg(long, default_value = "js")]
        format: String,
        #[arg(long)]
        pumen_port: Option<u16>,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Deterministically replay a saved script without LLM tokens.
    Run {
        id: String,
        #[arg(long)]
        avatar_id: Option<String>,
        #[arg(long)]
        read_only: bool,
        #[arg(long, action = ArgAction::Set)]
        stop_on_error: Option<bool>,
    },
}

#[derive(Debug, Subcommand)]
enum RouteCmd {
    /// List configured protocol routing rules.
    List,
    /// Add a protocol routing rule.
    Add {
        #[arg(long)]
        name: String,
        #[arg(long)]
        scheme: String,
        #[arg(long)]
        host: String,
        #[arg(long)]
        avatar: Option<String>,
        #[arg(long, default_value = "*")]
        path: String,
        #[arg(long, default_value_t = 100)]
        priority: i32,
        #[arg(long, default_value = "avatar")]
        action: String,
        #[arg(long)]
        no_auto_launch: bool,
    },
    /// Delete a protocol routing rule by ID.
    Delete { id: String },
    /// List pending link chooser requests awaiting avatar selection.
    Pending,
    /// Resolve or dismiss a pending link chooser request.
    ResolvePending {
        pending_id: String,
        #[arg(long)]
        avatar: Option<String>,
        #[arg(long)]
        remember: bool,
        #[arg(long)]
        dismiss: bool,
    },
}

#[derive(Debug, Subcommand)]
enum ProtocolCmd {
    /// Check HKCU handler registration status for a URL scheme.
    Status { scheme: String },
    /// Register `avk dispatch` as HKCU protocol handler for a URL scheme.
    Register {
        scheme: String,
        #[arg(long)]
        cli_path: Option<String>,
    },
    /// Unregister HKCU protocol handler for a URL scheme.
    Unregister { scheme: String },
}

#[derive(Debug, Subcommand)]
enum WindowCmd {
    /// List visible managed avatar browser windows.
    List,
    /// Arrange managed avatar browser windows.
    Arrange {
        #[arg(value_enum)]
        mode: WindowArrangeArg,
        /// Optional comma-separated avatar IDs to arrange.
        #[arg(long, value_delimiter = ',')]
        avatars: Vec<String>,
    },
}

enum Executor {
    Remote(String),
    Local(Arc<AvalokiteRuntime>),
}

impl Executor {
    fn open_local(data_dir: Option<PathBuf>) -> std::result::Result<Self, String> {
        let (default_data, kernels_dir, hook_dll) = AvalokiteRuntime::default_paths();
        let data_root = data_dir.unwrap_or(default_data);
        let rt = AvalokiteRuntime::open(data_root, kernels_dir, hook_dll)
            .map_err(|e| format!("failed to open local Avalokite runtime: {e}"))?;
        Ok(Self::Local(rt))
    }

    fn from_cli(server: Option<&str>, data_dir: Option<PathBuf>) -> std::result::Result<Self, (i32, String)> {
        if let Some(url) = server {
            if let Err(msg) = parse_loopback_http_url(url, "/pumen") {
                return Err((2, format!("invalid --server URL: {msg}")));
            }
            Ok(Self::Remote(url.to_string()))
        } else {
            Self::open_local(data_dir).map_err(|e| (1, e))
        }
    }

    async fn call(&self, command: &str, params: Value) -> std::result::Result<PumenResponse, String> {
        let req = PumenRequest {
            command: command.to_string(),
            params,
        };
        match self {
            Self::Remote(url) => post_pumen_http(url, &req, Duration::from_secs(60)).await,
            Self::Local(rt) => Ok(execute_pumen(rt, req, PermissionTier::FullAdmin).await),
        }
    }
}

fn parse_components(raw: &[String]) -> std::result::Result<Vec<ComponentKind>, String> {
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: ComponentKind =
            serde_json::from_value(Value::String(trimmed.to_ascii_lowercase())).map_err(|_| {
                format!(
                    "invalid component '{trimmed}' (expected one of: kernel, home, network, identity, extensions, window, access, cookies, bookmarks, storage)"
                )
            })?;
        out.push(parsed);
    }
    Ok(out)
}

fn parse_home_slices(raw: &[String]) -> std::result::Result<Vec<HomeSliceKind>, String> {
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: HomeSliceKind =
            serde_json::from_value(Value::String(trimmed.to_ascii_lowercase())).map_err(|_| {
                format!(
                    "invalid home slice '{trimmed}' (expected one of: bookmarks, preferences, extensions, local_storage, indexed_db, cache, history, cookies_db)"
                )
            })?;
        out.push(parsed);
    }
    Ok(out)
}

fn parse_host_override_entries(
    raw: &[String],
) -> std::result::Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    for item in raw {
        let Some((k, v)) = item.split_once('=') else {
            return Err(format!(
                "invalid --map entry '{item}' (expected HOST=TARGET, e.g. api.local=127.0.0.1:8080)"
            ));
        };
        let host = k.trim();
        let target = v.trim();
        if host.is_empty() || target.is_empty() {
            return Err(format!("invalid --map entry '{item}' (empty host or target)"));
        }
        map.insert(host.to_string(), target.to_string());
    }
    Ok(map)
}

fn parse_pref_custom_entries(raw: &[String]) -> std::result::Result<BTreeMap<String, Value>, String> {
    let mut map = BTreeMap::new();
    for item in raw {
        let Some((k, v)) = item.split_once('=') else {
            return Err(format!(
                "invalid --set entry '{item}' (expected DOT_PATH=VALUE, e.g. browser.show_home_button=true)"
            ));
        };
        let key = k.trim();
        if key.is_empty() {
            return Err(format!("invalid --set entry '{item}' (empty dot-path)"));
        }
        let val = serde_json::from_str::<Value>(v.trim())
            .unwrap_or_else(|_| Value::String(v.trim().to_string()));
        map.insert(key.to_string(), val);
    }
    Ok(map)
}

fn find_sibling_gui_exe_with<F>(current_exe: &Path, is_file: F) -> Option<PathBuf>
where
    F: Fn(&Path) -> bool,
{
    let dir = current_exe.parent()?;
    for name in ["avalokite.exe", "Avalokite.exe"] {
        let cand = dir.join(name);
        if is_file(&cand) {
            return Some(cand);
        }
    }
    None
}

fn find_sibling_gui_exe(current_exe: &Path) -> Option<PathBuf> {
    find_sibling_gui_exe_with(current_exe, |p| p.is_file())
}

fn maybe_spawn_gui_for_chooser(resp: &PumenResponse) {
    if !resp.ok {
        return;
    }
    let is_ask_chooser = resp
        .data
        .as_ref()
        .and_then(|d| d.get("action"))
        .and_then(|v| v.as_str())
        == Some("ask_chooser");
    if !is_ask_chooser {
        return;
    }
    if std::env::var("AVK_NO_GUI_SPAWN").ok().as_deref() == Some("1") {
        return;
    }
    let Ok(cur_exe) = std::env::current_exe() else {
        return;
    };
    let Some(gui_exe) = find_sibling_gui_exe(&cur_exe) else {
        return;
    };
    let mut cmd = std::process::Command::new(&gui_exe);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    let _ = cmd.spawn();
}

fn emit_and_exit(json_mode: bool, label: &str, resp: PumenResponse) -> ! {
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&resp).unwrap_or_else(|_| "{}".to_string())
        );
        std::process::exit(if resp.ok { 0 } else { 1 });
    }

    if !resp.ok {
        let msg = resp.error.unwrap_or_else(|| "unknown error".to_string());
        eprintln!("× error: {msg}");
        std::process::exit(1);
    }

    let data = resp.data.unwrap_or(Value::Null);
    render_human(label, &data);
    std::process::exit(0);
}

fn exit_err(json_mode: bool, code: i32, msg: impl Into<String>) -> ! {
    let text = msg.into();
    if json_mode {
        let resp = PumenResponse::err(text);
        println!(
            "{}",
            serde_json::to_string_pretty(&resp).unwrap_or_else(|_| "{\"ok\":false}".to_string())
        );
    } else {
        eprintln!("× error: {text}");
    }
    std::process::exit(code);
}

fn render_human(label: &str, data: &Value) {
    match label {
        "ping" => {
            println!(
                "✓ {} ({}) v{}",
                data["app"].as_str().unwrap_or("Avalokite"),
                data["name_zh"].as_str().unwrap_or("观世音"),
                data["version"].as_str().unwrap_or(APP_VERSION)
            );
            if let Some(d) = data["data_root"].as_str() {
                println!("  data_root: {d}");
            }
            if let Some(k) = data["kernels_dir"].as_str() {
                println!("  kernels_dir: {k}");
            }
            println!(
                "  hook_dll_available: {}",
                data["hook_dll_available"].as_bool().unwrap_or(false)
            );
        }
        "avatar.list" => {
            let avatars = data["avatars"].as_array().cloned().unwrap_or_default();
            let states = data["states"].as_array().cloned().unwrap_or_default();
            if avatars.is_empty() {
                println!("(no avatars configured)");
                return;
            }
            for av in avatars {
                let id = av["id"].as_str().unwrap_or("-");
                let name = av["name"].as_str().unwrap_or("-");
                let preset = av["preset"].as_str().unwrap_or("custom");
                let dojo = av["dojo"].as_str().unwrap_or("-");
                let state = states.iter().find(|s| s["avatar_id"].as_str() == Some(id));
                let status = if let Some(st) = state {
                    let pid = st["pid"].as_u64().unwrap_or(0);
                    let cdp = st["cdp_port"]
                        .as_u64()
                        .map(|p| format!(" cdp={p}"))
                        .unwrap_or_default();
                    let susp = if st["suspended"].as_bool().unwrap_or(false) {
                        " [suspended]"
                    } else {
                        ""
                    };
                    format!("● running pid={pid}{cdp}{susp}")
                } else {
                    "stopped".to_string()
                };
                println!("{id}  {name}  [{preset}]  dojo={dojo}  {status}");
            }
        }
        "kernel.list" => {
            let list = data.as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                println!("(no browser kernels detected)");
                return;
            }
            for k in list {
                println!(
                    "{}  [{}] ({})  {}",
                    k["id"].as_str().unwrap_or("-"),
                    k["kind"].as_str().unwrap_or("-"),
                    k["source"].as_str().unwrap_or("-"),
                    k["executable_path"].as_str().unwrap_or("-")
                );
            }
        }
        "kernel.install_hint" => {
            if let Some(cmd) = data["command"].as_str() {
                println!("{cmd}");
            } else {
                println!("{}", serde_json::to_string_pretty(data).unwrap_or_default());
            }
        }
        "tab.list" => {
            let tabs = data.as_array().cloned().unwrap_or_default();
            if tabs.is_empty() {
                println!("(no open tabs)");
                return;
            }
            for t in tabs {
                println!(
                    "{}  {}  {}",
                    t["id"].as_str().unwrap_or("-"),
                    t["title"].as_str().unwrap_or("-"),
                    t["url"].as_str().unwrap_or("-")
                );
            }
        }
        "snapshot.list" => {
            let snaps = data.as_array().cloned().unwrap_or_default();
            if snaps.is_empty() {
                println!("(no snapshots)");
                return;
            }
            for s in snaps {
                println!(
                    "{}  avatar={}  {}  tabs={} cookies={}",
                    s["id"].as_str().unwrap_or("-"),
                    s["avatar_id"].as_str().unwrap_or("-"),
                    s["name"].as_str().unwrap_or("-"),
                    s["tab_count"].as_u64().unwrap_or(0),
                    s["cookie_count"].as_u64().unwrap_or(0)
                );
            }
        }
        "route.list" => {
            let rules = data.as_array().cloned().unwrap_or_default();
            if rules.is_empty() {
                println!("(no protocol routes)");
                return;
            }
            for r in rules {
                println!(
                    "{}  [prio={}]  {}://{}{} -> {} ({})",
                    r["id"].as_str().unwrap_or("-"),
                    r["priority"].as_i64().unwrap_or(0),
                    r["scheme"].as_str().unwrap_or("*"),
                    r["host_pattern"].as_str().unwrap_or("*"),
                    r["path_pattern"].as_str().unwrap_or("*"),
                    r["target_avatar_id"].as_str().unwrap_or(r["action"].as_str().unwrap_or("ask")),
                    r["name"].as_str().unwrap_or("-")
                );
            }
        }
        "debug.screenshot" => {
            println!(
                "✓ saved screenshot to {} ({} bytes, {})",
                data["saved"].as_str().unwrap_or("-"),
                data["bytes"].as_u64().unwrap_or(0),
                data["format"].as_str().unwrap_or("png")
            );
        }
        "bookmark.export_html" => {
            if let Some(html) = data["html"].as_str() {
                print!("{html}");
            } else {
                println!("{}", serde_json::to_string_pretty(data).unwrap_or_default());
            }
        }
        "cookie.export_netscape" => {
            if let Some(txt) = data["text"].as_str() {
                print!("{txt}");
            } else {
                println!("{}", serde_json::to_string_pretty(data).unwrap_or_default());
            }
        }
        "identity.verify" => {
            let all_passed = data["all_passed"].as_bool().unwrap_or(false);
            let passed = data["passed"].as_u64().unwrap_or(0);
            let diff = data["diff"].as_u64().unwrap_or(0);
            let skipped = data["skipped"].as_u64().unwrap_or(0);
            println!(
                "{} identity.verify: passed={passed} diff={diff} skipped={skipped}",
                if all_passed { "✓" } else { "×" }
            );
            if let Some(items) = data["items"].as_array() {
                for it in items {
                    let st = it["status"].as_str().unwrap_or("SKIP");
                    let field = it["field"].as_str().unwrap_or("-");
                    let exp = it["expected"].as_str().unwrap_or("-");
                    let act = it["actual"].as_str().unwrap_or("-");
                    println!("  [{st:4}] {field}: expected={exp} actual={act}");
                }
            }
        }
        "page.markdown" => {
            if let Some(md) = data["markdown"].as_str() {
                println!("{md}");
            } else {
                println!("{}", serde_json::to_string_pretty(data).unwrap_or_default());
            }
        }
        "page.semantic_tree" => {
            if let Some(tree) = data["tree"].as_str() {
                println!("{tree}");
            } else {
                println!("{}", serde_json::to_string_pretty(data).unwrap_or_default());
            }
        }
        "page.state" => {
            if data["url"].is_string() || data["title"].is_string() {
                let status = data["http_status"]
                    .as_u64()
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "-".to_string());
                let title = data["title"].as_str().unwrap_or("-");
                let url = data["url"].as_str().unwrap_or("-");
                println!("status={status}  title={title}  url={url}");
            } else {
                println!("{}", serde_json::to_string_pretty(data).unwrap_or_default());
            }
        }
        "fast.fetch" => {
            if let Some(body) = data["content"]
                .as_str()
                .or_else(|| data["markdown"].as_str())
            {
                let status = data["status"]
                    .as_u64()
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "-".to_string());
                let final_url = data["final_url"]
                    .as_str()
                    .or_else(|| data["url"].as_str())
                    .unwrap_or("-");
                println!("HTTP {status}  {final_url}");
                println!("{body}");
            } else {
                println!("{}", serde_json::to_string_pretty(data).unwrap_or_default());
            }
        }
        "script.export" => {
            if let Some(code) = data["code"]
                .as_str()
                .or_else(|| data["content"].as_str())
                .or_else(|| data["script"].as_str())
            {
                print!("{code}");
            } else {
                println!("{}", serde_json::to_string_pretty(data).unwrap_or_default());
            }
        }
        "script.list" => {
            let recording = data["recording"].as_bool().unwrap_or(false);
            let scripts = data["scripts"]
                .as_array()
                .or_else(|| data.as_array())
                .cloned()
                .unwrap_or_default();
            if recording {
                println!(
                    "● recording active: {} ({} steps)",
                    data["active_name"].as_str().unwrap_or("-"),
                    data["active_steps"].as_u64().unwrap_or(0)
                );
            }
            if scripts.is_empty() {
                println!("(no saved scripts)");
                return;
            }
            for s in scripts {
                let steps_len = s["steps"].as_array().map(|a| a.len()).unwrap_or(0);
                println!(
                    "{}  {}  steps={}  read_only_safe={}",
                    s["id"].as_str().unwrap_or("-"),
                    s["name"].as_str().unwrap_or("-"),
                    steps_len,
                    s["read_only_safe"].as_bool().unwrap_or(false)
                );
            }
        }
        "system.doctor" => {
            let ok = data["ok"].as_bool().unwrap_or(false);
            let ver = data["version"].as_str().unwrap_or(APP_VERSION);
            let plat = data["platform"].as_str().unwrap_or("-");
            println!("{} Avalokite Doctor v{ver} ({plat})", if ok { "✓" } else { "×" });
            if let Some(checks) = data["checks"].as_array() {
                for c in checks {
                    let st = c["status"].as_str().unwrap_or("info");
                    let id = c["id"].as_str().unwrap_or("-");
                    let sum = c["summary"].as_str().unwrap_or("-");
                    println!("  [{st}] {id}: {sum}");
                }
            }
        }
        "system.env_keys" => {
            if let Some(keys) = data["keys"].as_array().or_else(|| data.as_array()) {
                if keys.is_empty() {
                    println!("(no AVK_* environment variables set)");
                } else {
                    for k in keys {
                        if let Some(s) = k.as_str() {
                            println!("{s}");
                        }
                    }
                }
            } else {
                println!("{}", serde_json::to_string_pretty(data).unwrap_or_default());
            }
        }
        _ => {
            println!(
                "{}",
                serde_json::to_string_pretty(data).unwrap_or_else(|_| data.to_string())
            );
        }
    }
}

#[tokio::main]
async fn main() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();

    let cli = Cli::parse();
    let json_mode = cli.json;
    let server_url = cli.server;
    let data_dir = cli.data_dir;

    match cli.command {
        // Special lifecycle command: `avk daemon`
        Commands::Daemon { port, tier } => {
            let (default_data, kernels_dir, hook_dll) = AvalokiteRuntime::default_paths();
            let data_root = data_dir.unwrap_or(default_data);
            let rt = match AvalokiteRuntime::open(data_root, kernels_dir, hook_dll) {
                Ok(rt) => rt,
                Err(e) => exit_err(json_mode, 1, format!("failed to open runtime: {e}")),
            };
            let granted: PermissionTier = tier.into();
            let (actual_port, handle) = match start_pumen_http_server(rt.clone(), port, granted).await
            {
                Ok(res) => res,
                Err(e) => exit_err(json_mode, 1, format!("failed to bind Pumen daemon: {e}")),
            };

            let ready = json!({
                "ok": true,
                "ready": true,
                "app": "Avalokite",
                "version": APP_VERSION,
                "url": format!("http://127.0.0.1:{actual_port}"),
                "pumen_endpoint": format!("http://127.0.0.1:{actual_port}/pumen"),
                "port": actual_port,
                "tier": tier_label(granted),
                "data_root": rt.data_root,
            });
            println!("{}", serde_json::to_string(&ready).unwrap_or_default());
            let _ = std::io::stdout().flush();

            let _ = tokio::signal::ctrl_c().await;
            let _ = rt.stop_all_avatars().await;
            handle.abort();
            std::process::exit(0);
        }

        // Special fallback command: `avk dispatch <url> [--avatar <id>]`
        Commands::Dispatch { url, avatar } => {
            let mut params = Map::new();
            params.insert("url".to_string(), json!(url));
            if let Some(aid) = avatar {
                params.insert("avatar_id".to_string(), json!(aid));
            }
            let req = PumenRequest {
                command: "route.dispatch".to_string(),
                params: Value::Object(params),
            };

            if let Some(ref srv) = server_url {
                if let Err(msg) = parse_loopback_http_url(srv, "/pumen") {
                    exit_err(json_mode, 2, format!("invalid --server URL: {msg}"));
                }
                match post_pumen_http(srv, &req, Duration::from_secs(30)).await {
                    Ok(resp) => emit_and_exit(json_mode, "route.dispatch", resp),
                    Err(e) => exit_err(json_mode, 1, e),
                }
            } else {
                let default_daemon = format!("http://127.0.0.1:{DEFAULT_PUMEN_PORT}");
                match post_pumen_http_detailed(
                    &default_daemon,
                    &req,
                    Duration::from_millis(600),
                    Duration::from_secs(30),
                )
                .await
                {
                    Ok(resp) => emit_and_exit(json_mode, "route.dispatch", resp),
                    Err(HttpClientError::Connect(_)) => {
                        // Daemon not running on 127.0.0.1:17890 -> fall back to local runtime.
                        let exec = match Executor::open_local(data_dir) {
                            Ok(e) => e,
                            Err(e) => exit_err(json_mode, 1, e),
                        };
                        match exec.call(&req.command, req.params).await {
                            Ok(resp) => {
                                maybe_spawn_gui_for_chooser(&resp);
                                emit_and_exit(json_mode, "route.dispatch", resp)
                            }
                            Err(e) => exit_err(json_mode, 1, e),
                        }
                    }
                    Err(HttpClientError::Protocol(e)) => exit_err(json_mode, 1, e),
                }
            }
        }

        // Multi-step command: `avk proxy add-rule`
        Commands::Proxy {
            action:
                ProxyCmd::AddRule {
                    id,
                    name,
                    pattern,
                    ua,
                    replace_body,
                    replace_status,
                    replace_content_type,
                },
        } => {
            let exec = match Executor::from_cli(server_url.as_deref(), data_dir) {
                Ok(e) => e,
                Err((code, msg)) => exit_err(json_mode, code, msg),
            };
            let get_resp = match exec.call("avatar.get", json!({ "id": id })).await {
                Ok(r) => r,
                Err(e) => exit_err(json_mode, 1, e),
            };
            if !get_resp.ok {
                emit_and_exit(json_mode, "proxy.rules_set", get_resp);
            }
            let profile: AvatarProfile = match serde_json::from_value(
                get_resp.data.unwrap_or(Value::Null),
            ) {
                Ok(p) => p,
                Err(e) => exit_err(json_mode, 1, format!("failed to decode avatar profile: {e}")),
            };
            let mut rules = profile.network.rewrite_rules;
            let mut rule = RewriteRule::default();
            rule.name = name;
            rule.url_pattern = pattern;
            if let Some(ua_val) = ua {
                rule.set_request_headers
                    .insert("User-Agent".to_string(), ua_val);
            }
            if let Some(body_val) = replace_body {
                rule.replace_body = Some(body_val);
                rule.replace_status = Some(replace_status.unwrap_or(200));
                rule.replace_content_type = Some(
                    replace_content_type.unwrap_or_else(|| "text/html; charset=utf-8".to_string()),
                );
            } else {
                rule.replace_status = replace_status;
                rule.replace_content_type = replace_content_type;
            }
            let added_rule_id = rule.id.clone();
            rules.push(rule);
            let total_rules = rules.len();

            match exec
                .call("proxy.rules_set", json!({ "id": id, "rules": rules }))
                .await
            {
                Ok(mut resp) => {
                    if resp.ok {
                        resp.data = Some(json!({
                            "ok": true,
                            "avatar_id": id,
                            "added_rule_id": added_rule_id,
                            "total_rules": total_rules
                        }));
                    }
                    emit_and_exit(json_mode, "proxy.rules_set", resp);
                }
                Err(e) => exit_err(json_mode, 1, e),
            }
        }

        // Post-processed command: `avk debug screenshot`
        Commands::Debug {
            action:
                DebugCmd::Screenshot {
                    id,
                    out_png,
                    format,
                    quality,
                    full_page,
                    auto_jpeg_fallback,
                    tab_id,
                },
        } => {
            let exec = match Executor::from_cli(server_url.as_deref(), data_dir) {
                Ok(e) => e,
                Err((code, msg)) => exit_err(json_mode, code, msg),
            };
            let mut params = Map::new();
            params.insert("id".to_string(), json!(id));
            params.insert("format".to_string(), json!(format));
            params.insert("full_page".to_string(), json!(full_page));
            if let Some(q) = quality {
                params.insert("quality".to_string(), json!(q));
            }
            if let Some(fb) = auto_jpeg_fallback {
                params.insert("auto_jpeg_fallback".to_string(), json!(fb));
            }
            if let Some(tid) = tab_id {
                params.insert("tab_id".to_string(), json!(tid));
            }
            let resp = match exec.call("debug.screenshot", Value::Object(params)).await {
                Ok(r) => r,
                Err(e) => exit_err(json_mode, 1, e),
            };
            if !resp.ok {
                emit_and_exit(json_mode, "debug.screenshot", resp);
            }
            let data = resp.data.unwrap_or(Value::Null);
            let Some(b64) = data.get("base64").and_then(|v| v.as_str()) else {
                exit_err(json_mode, 1, "screenshot response missing base64 data");
            };
            let bytes = match base64::engine::general_purpose::STANDARD.decode(b64) {
                Ok(b) => b,
                Err(e) => exit_err(json_mode, 1, format!("failed to decode screenshot base64: {e}")),
            };
            if let Some(parent) = out_png.parent() {
                if !parent.as_os_str().is_empty() {
                    if let Err(e) = std::fs::create_dir_all(parent) {
                        exit_err(json_mode, 1, format!("failed to create output dir: {e}"));
                    }
                }
            }
            if let Err(e) = std::fs::write(&out_png, &bytes) {
                exit_err(
                    json_mode,
                    1,
                    format!("failed to write screenshot file '{}': {e}", out_png.display()),
                );
            }
            let saved_resp = PumenResponse::ok(json!({
                "saved": out_png.to_string_lossy(),
                "bytes": bytes.len(),
                "format": data.get("format").and_then(|v| v.as_str()).unwrap_or(&format)
            }));
            emit_and_exit(json_mode, "debug.screenshot", saved_resp);
        }

        // Post-processed command: `avk page pdf --out <file.pdf>`
        Commands::Page {
            action:
                PageCmd::Pdf {
                    avatar_id,
                    out: Some(out_pdf),
                    landscape,
                    no_background,
                    tab_id,
                },
        } => {
            let exec = match Executor::from_cli(server_url.as_deref(), data_dir) {
                Ok(e) => e,
                Err((code, msg)) => exit_err(json_mode, code, msg),
            };
            let mut params = Map::new();
            params.insert("avatar_id".into(), json!(avatar_id));
            params.insert("landscape".into(), json!(landscape));
            params.insert("print_background".into(), json!(!no_background));
            if let Some(tid) = tab_id {
                params.insert("tab_id".into(), json!(tid));
            }
            let resp = match exec.call("page.pdf", Value::Object(params)).await {
                Ok(r) => r,
                Err(e) => exit_err(json_mode, 1, e),
            };
            if !resp.ok {
                emit_and_exit(json_mode, "page.pdf", resp);
            }
            let data = resp.data.unwrap_or(Value::Null);
            let Some(b64) = data.get("pdf_base64").and_then(|v| v.as_str()) else {
                exit_err(json_mode, 1, "page.pdf response missing pdf_base64");
            };
            let bytes = match base64::engine::general_purpose::STANDARD.decode(b64) {
                Ok(b) => b,
                Err(e) => exit_err(json_mode, 1, format!("failed to decode PDF base64: {e}")),
            };
            if let Some(parent) = out_pdf.parent() {
                if !parent.as_os_str().is_empty() {
                    if let Err(e) = std::fs::create_dir_all(parent) {
                        exit_err(json_mode, 1, format!("failed to create output dir: {e}"));
                    }
                }
            }
            if let Err(e) = std::fs::write(&out_pdf, &bytes) {
                exit_err(
                    json_mode,
                    1,
                    format!("failed to write PDF file '{}': {e}", out_pdf.display()),
                );
            }
            let saved_resp = PumenResponse::ok(json!({
                "saved": out_pdf.to_string_lossy(),
                "byte_len": bytes.len()
            }));
            emit_and_exit(json_mode, "page.pdf", saved_resp);
        }

        // Post-processed command: `avk network har --out <file.har>`
        Commands::Network {
            action:
                NetworkCmd::Har {
                    avatar_id,
                    out: Some(out_har),
                    tab_id,
                },
        } => {
            let exec = match Executor::from_cli(server_url.as_deref(), data_dir) {
                Ok(e) => e,
                Err((code, msg)) => exit_err(json_mode, code, msg),
            };
            let mut params = Map::new();
            params.insert("avatar_id".into(), json!(avatar_id));
            if let Some(tid) = tab_id {
                params.insert("tab_id".into(), json!(tid));
            }
            let resp = match exec.call("network.export_har", Value::Object(params)).await {
                Ok(r) => r,
                Err(e) => exit_err(json_mode, 1, e),
            };
            if !resp.ok {
                emit_and_exit(json_mode, "network.export_har", resp);
            }
            let data = resp.data.unwrap_or(Value::Null);
            let pretty = serde_json::to_string_pretty(&data).unwrap_or_else(|_| "{}".into());
            if let Some(parent) = out_har.parent() {
                if !parent.as_os_str().is_empty() {
                    if let Err(e) = std::fs::create_dir_all(parent) {
                        exit_err(json_mode, 1, format!("failed to create output dir: {e}"));
                    }
                }
            }
            if let Err(e) = std::fs::write(&out_har, pretty.as_bytes()) {
                exit_err(
                    json_mode,
                    1,
                    format!("failed to write HAR file '{}': {e}", out_har.display()),
                );
            }
            let entries_count = data["log"]["entries"]
                .as_array()
                .map(|a| a.len())
                .unwrap_or(0);
            let saved_resp = PumenResponse::ok(json!({
                "saved": out_har.to_string_lossy(),
                "bytes": pretty.len(),
                "entries": entries_count
            }));
            emit_and_exit(json_mode, "network.export_har", saved_resp);
        }

        // Post-processed command: `avk script export <id> --out <file>`
        Commands::Script {
            action:
                ScriptCmd::Export {
                    id,
                    format,
                    pumen_port,
                    out: Some(out_file),
                },
        } => {
            let exec = match Executor::from_cli(server_url.as_deref(), data_dir) {
                Ok(e) => e,
                Err((code, msg)) => exit_err(json_mode, code, msg),
            };
            let mut params = Map::new();
            params.insert("id".into(), json!(id));
            params.insert("format".into(), json!(format));
            if let Some(port) = pumen_port {
                params.insert("pumen_port".into(), json!(port));
            }
            let resp = match exec.call("script.export", Value::Object(params)).await {
                Ok(r) => r,
                Err(e) => exit_err(json_mode, 1, e),
            };
            if !resp.ok {
                emit_and_exit(json_mode, "script.export", resp);
            }
            let data = resp.data.unwrap_or(Value::Null);
            let Some(code) = data
                .get("code")
                .or_else(|| data.get("content"))
                .or_else(|| data.get("script"))
                .and_then(|v| v.as_str())
            else {
                exit_err(json_mode, 1, "script.export response missing code content");
            };
            if let Some(parent) = out_file.parent() {
                if !parent.as_os_str().is_empty() {
                    if let Err(e) = std::fs::create_dir_all(parent) {
                        exit_err(json_mode, 1, format!("failed to create output dir: {e}"));
                    }
                }
            }
            if let Err(e) = std::fs::write(&out_file, code.as_bytes()) {
                exit_err(
                    json_mode,
                    1,
                    format!("failed to write exported script '{}': {e}", out_file.display()),
                );
            }
            let saved_resp = PumenResponse::ok(json!({
                "saved": out_file.to_string_lossy(),
                "bytes": code.len(),
                "format": format
            }));
            emit_and_exit(json_mode, "script.export.saved", saved_resp);
        }

        // Standard single-dispatch Pumen commands
        other => {
            let (cmd, params) = match build_single_pumen(other) {
                Ok(pair) => pair,
                Err((code, msg)) => exit_err(json_mode, code, msg),
            };
            let exec = match Executor::from_cli(server_url.as_deref(), data_dir) {
                Ok(e) => e,
                Err((code, msg)) => exit_err(json_mode, code, msg),
            };
            match exec.call(&cmd, params).await {
                Ok(resp) => emit_and_exit(json_mode, &cmd, resp),
                Err(e) => exit_err(json_mode, 1, e),
            }
        }
    }
}

fn build_single_pumen(cmd: Commands) -> std::result::Result<(String, Value), (i32, String)> {
    match cmd {
        Commands::Ping => Ok(("ping".into(), json!({}))),
        Commands::Doctor => Ok(("system.doctor".into(), json!({}))),
        Commands::EnvKeys => Ok(("system.env_keys".into(), json!({}))),

        Commands::Gateway { action } => match action {
            GatewayCmd::Endpoints { avatar_id } => {
                let mut m = Map::new();
                if let Some(aid) = avatar_id {
                    m.insert("avatar_id".into(), json!(aid));
                }
                Ok(("gateway.endpoints".into(), Value::Object(m)))
            }
        },

        Commands::Script { action } => match action {
            ScriptCmd::RecordStart {
                avatar_id,
                name,
                description,
            } => {
                let mut m = Map::new();
                if let Some(aid) = avatar_id {
                    m.insert("avatar_id".into(), json!(aid));
                }
                if let Some(n) = name {
                    m.insert("name".into(), json!(n));
                }
                if let Some(d) = description {
                    m.insert("description".into(), json!(d));
                }
                Ok(("script.record_start".into(), Value::Object(m)))
            }
            ScriptCmd::RecordStop {
                save,
                name,
                description,
            } => {
                let mut m = Map::new();
                if let Some(s) = save {
                    m.insert("save".into(), json!(s));
                }
                if let Some(n) = name {
                    m.insert("name".into(), json!(n));
                }
                if let Some(d) = description {
                    m.insert("description".into(), json!(d));
                }
                Ok(("script.record_stop".into(), Value::Object(m)))
            }
            ScriptCmd::List => Ok(("script.list".into(), json!({}))),
            ScriptCmd::Delete { id } => Ok(("script.delete".into(), json!({ "id": id }))),
            ScriptCmd::Export {
                id,
                format,
                pumen_port,
                out: _,
            } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("format".into(), json!(format));
                if let Some(port) = pumen_port {
                    m.insert("pumen_port".into(), json!(port));
                }
                Ok(("script.export".into(), Value::Object(m)))
            }
            ScriptCmd::Run {
                id,
                avatar_id,
                read_only,
                stop_on_error,
            } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                if let Some(aid) = avatar_id {
                    m.insert("avatar_id".into(), json!(aid));
                }
                if read_only {
                    m.insert("read_only".into(), json!(true));
                }
                if let Some(soe) = stop_on_error {
                    m.insert("stop_on_error".into(), json!(soe));
                }
                Ok(("script.run".into(), Value::Object(m)))
            }
        },

        Commands::Avatar { action } => match action {
            AvatarCmd::List => Ok(("avatar.list".into(), json!({}))),
            AvatarCmd::Get { id } => Ok(("avatar.get".into(), json!({ "id": id }))),
            AvatarCmd::CreatePreset { name, preset } => {
                let kind: PresetKind = preset.into();
                Ok(("preset.create".into(), json!({ "name": name, "preset": kind })))
            }
            AvatarCmd::BatchCreate {
                prefix,
                count,
                preset,
                dojo,
            } => {
                let kind: PresetKind = preset.into();
                let mut m = Map::new();
                m.insert("prefix".into(), json!(prefix));
                m.insert("count".into(), json!(count));
                m.insert("preset".into(), json!(kind));
                if let Some(d) = dojo {
                    m.insert("dojo".into(), json!(d));
                }
                Ok(("avatar.batch_create".into(), Value::Object(m)))
            }
            AvatarCmd::Clone {
                id,
                name,
                no_copy_files,
            } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("copy_home_files".into(), json!(!no_copy_files));
                if let Some(n) = name {
                    m.insert("name".into(), json!(n));
                }
                Ok(("avatar.clone".into(), Value::Object(m)))
            }
            AvatarCmd::Swap {
                target_id,
                source_id,
                components,
            } => {
                let parsed = parse_components(&components).map_err(|e| (2, e))?;
                if parsed.is_empty() {
                    return Err((2, "at least one component must be specified".into()));
                }
                Ok((
                    "avatar.swap_components".into(),
                    json!({
                        "target_id": target_id,
                        "source_id": source_id,
                        "components": parsed
                    }),
                ))
            }
            AvatarCmd::Launch { id } => Ok(("avatar.launch".into(), json!({ "id": id }))),
            AvatarCmd::Stop { id } => Ok(("avatar.stop".into(), json!({ "id": id }))),
            AvatarCmd::StopAll => Ok(("avatar.stop_all".into(), json!({}))),
            AvatarCmd::BatchClone {
                source_avatar_id,
                count,
                name_prefix,
                no_copy_data,
            } => {
                let mut m = Map::new();
                m.insert("source_avatar_id".into(), json!(source_avatar_id));
                m.insert("count".into(), json!(count));
                m.insert("copy_data".into(), json!(!no_copy_data));
                if let Some(p) = name_prefix {
                    m.insert("name_prefix".into(), json!(p));
                }
                Ok(("avatar.batch_clone".into(), Value::Object(m)))
            }
            AvatarCmd::BatchLaunch { avatar_ids } => Ok((
                "avatar.batch_launch".into(),
                json!({ "avatar_ids": avatar_ids }),
            )),
            AvatarCmd::BatchStop { avatar_ids } => Ok((
                "avatar.batch_stop".into(),
                json!({ "avatar_ids": avatar_ids }),
            )),
            AvatarCmd::BatchApplyLibrary {
                template_id,
                avatars,
            } => Ok((
                "avatar.batch_apply_library".into(),
                json!({ "avatar_ids": avatars, "template_id": template_id }),
            )),
            AvatarCmd::Delete { id, keep_data } => Ok((
                "avatar.delete".into(),
                json!({ "id": id, "delete_data_dir": !keep_data }),
            )),
        },

        Commands::Kernel { action } => match action {
            KernelCmd::List => Ok(("kernel.list".into(), json!({}))),
            KernelCmd::Matrix => Ok(("kernel.matrix".into(), json!({}))),
            KernelCmd::InstallHint { target } => Ok((
                "kernel.install_hint".into(),
                json!({ "target": target.as_str() }),
            )),
            KernelCmd::Install { target, proxy } => {
                let mut m = Map::new();
                m.insert("target".into(), json!(target.as_str()));
                if let Some(px) = proxy {
                    m.insert("proxy_url".into(), json!(px));
                }
                Ok(("kernel.install_start".into(), Value::Object(m)))
            }
            KernelCmd::InstallStatus { task_id } => {
                let mut m = Map::new();
                if let Some(tid) = task_id {
                    m.insert("task_id".into(), json!(tid));
                }
                Ok(("kernel.install_status".into(), Value::Object(m)))
            }
        },

        Commands::Takeover { action } => match action {
            TakeoverCmd::Recipes => Ok(("recipe.list".into(), json!({}))),
            TakeoverCmd::DiscoverProfiles => Ok(("takeover.discover_profiles".into(), json!({}))),
            TakeoverCmd::Inspect { dir } => Ok(("takeover.inspect".into(), json!({ "dir": dir }))),
            TakeoverCmd::ProbeBinary { path } => {
                Ok(("takeover.probe_binary".into(), json!({ "path": path })))
            }
            TakeoverCmd::LiveProbe {
                executable_path,
                isolate_env_dirs,
            } => {
                let mut m = Map::new();
                m.insert("executable_path".into(), json!(executable_path));
                if isolate_env_dirs {
                    m.insert("isolate_env_dirs".into(), json!(true));
                }
                Ok(("takeover.live_probe".into(), Value::Object(m)))
            }
            TakeoverCmd::Create {
                name,
                exe,
                recipe,
                source_dir,
                copy_components,
                mobile,
            } => {
                let parsed_comps = parse_components(&copy_components).map_err(|e| (2, e))?;
                let mut m = Map::new();
                m.insert("name".into(), json!(name));
                m.insert("executable_path".into(), json!(exe));
                m.insert("recipe_id".into(), json!(recipe));
                m.insert("copy_components".into(), json!(parsed_comps));
                m.insert("mobile_emulation".into(), json!(mobile));
                if let Some(sd) = source_dir {
                    m.insert("source_profile_dir".into(), json!(sd));
                }
                Ok(("takeover.create".into(), Value::Object(m)))
            }
        },

        Commands::Recipe { action } => match action {
            RecipeCmd::List => Ok(("recipe.list".into(), json!({}))),
            RecipeCmd::Upsert {
                recipe_json_or_file,
            } => {
                let raw = if Path::new(&recipe_json_or_file).is_file() {
                    std::fs::read_to_string(&recipe_json_or_file).map_err(|e| {
                        (
                            1,
                            format!("failed to read recipe JSON file '{recipe_json_or_file}': {e}"),
                        )
                    })?
                } else {
                    recipe_json_or_file
                };
                let recipe_val: Value = serde_json::from_str(&raw)
                    .map_err(|e| (2, format!("invalid recipe JSON: {e}")))?;
                Ok(("recipe.upsert".into(), json!({ "recipe": recipe_val })))
            }
            RecipeCmd::Delete { id } => Ok(("recipe.delete".into(), json!({ "id": id }))),
            RecipeCmd::MobileUas => Ok(("recipe.mobile_ua_presets".into(), json!({}))),
        },

        Commands::Tab { action } => match action {
            TabCmd::List { id } => Ok(("tab.list".into(), json!({ "id": id }))),
            TabCmd::Open { id, url } => Ok(("tab.open".into(), json!({ "id": id, "url": url }))),
            TabCmd::Close { id, tab_id } => {
                Ok(("tab.close".into(), json!({ "id": id, "tab_id": tab_id })))
            }
            TabCmd::Navigate { id, url, tab_id } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("url".into(), json!(url));
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("tab.navigate".into(), Value::Object(m)))
            }
            TabCmd::Activate { avatar_id, tab_id } => Ok((
                "tab.activate".into(),
                json!({ "avatar_id": avatar_id, "tab_id": tab_id }),
            )),
        },

        Commands::Cookie { action } => match action {
            CookieCmd::List { id } => Ok(("cookie.list".into(), json!({ "id": id }))),
            CookieCmd::Set {
                id,
                name,
                value,
                domain,
                url,
                path,
                secure,
                http_only,
            } => {
                let mut cookie = Map::new();
                cookie.insert("name".into(), json!(name));
                cookie.insert("value".into(), json!(value));
                cookie.insert("domain".into(), json!(domain));
                if let Some(u) = url {
                    cookie.insert("url".into(), json!(u));
                }
                if let Some(p) = path {
                    cookie.insert("path".into(), json!(p));
                }
                if secure {
                    cookie.insert("secure".into(), json!(true));
                }
                if http_only {
                    cookie.insert("httpOnly".into(), json!(true));
                }
                Ok((
                    "cookie.set".into(),
                    json!({ "id": id, "cookie": Value::Object(cookie) }),
                ))
            }
            CookieCmd::Delete {
                id,
                name,
                domain,
                url,
            } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("name".into(), json!(name));
                if let Some(d) = domain {
                    m.insert("domain".into(), json!(d));
                }
                if let Some(u) = url {
                    m.insert("url".into(), json!(u));
                }
                Ok(("cookie.delete".into(), Value::Object(m)))
            }
            CookieCmd::ExportNetscape { id } => {
                Ok(("cookie.export_netscape".into(), json!({ "id": id })))
            }
            CookieCmd::ImportNetscape { id, file } => {
                let text = std::fs::read_to_string(&file).map_err(|e| {
                    (
                        1,
                        format!("failed to read Netscape cookies file '{}': {e}", file.display()),
                    )
                })?;
                Ok((
                    "cookie.import_netscape".into(),
                    json!({ "id": id, "text": text }),
                ))
            }
        },

        Commands::Bookmark { action } => match action {
            BookmarkCmd::List { id } => Ok(("bookmark.list".into(), json!({ "id": id }))),
            BookmarkCmd::Add {
                id,
                name,
                url,
                folder,
            } => Ok((
                "bookmark.add".into(),
                json!({ "id": id, "folder": folder, "name": name, "url": url }),
            )),
            BookmarkCmd::Delete { id, url } => {
                Ok(("bookmark.delete".into(), json!({ "id": id, "url": url })))
            }
            BookmarkCmd::Merge { id, source_dir } => Ok((
                "bookmark.merge".into(),
                json!({ "id": id, "source_dir": source_dir }),
            )),
            BookmarkCmd::ExportHtml { id } => {
                Ok(("bookmark.export_html".into(), json!({ "id": id })))
            }
            BookmarkCmd::ImportHtml { id, html_or_file } => {
                let html = if Path::new(&html_or_file).is_file() {
                    std::fs::read_to_string(&html_or_file).map_err(|e| {
                        (
                            1,
                            format!("failed to read bookmark HTML file '{html_or_file}': {e}"),
                        )
                    })?
                } else {
                    html_or_file
                };
                Ok(("bookmark.import_html".into(), json!({ "id": id, "html": html })))
            }
        },

        Commands::History { id, query, limit } => {
            let mut m = Map::new();
            m.insert("id".into(), json!(id));
            m.insert("limit".into(), json!(limit));
            if let Some(q) = query {
                m.insert("query".into(), json!(q));
            }
            Ok(("history.list".into(), Value::Object(m)))
        }

        Commands::Extension { action } => match action {
            ExtensionCmd::List { id } => Ok(("extension.list".into(), json!({ "id": id }))),
            ExtensionCmd::Inspect { dir } => {
                Ok(("extension.inspect_dir".into(), json!({ "dir": dir })))
            }
            ExtensionCmd::InstallArchive {
                avatar_id,
                archive_path,
            } => Ok((
                "extension.install_archive".into(),
                json!({ "avatar_id": avatar_id, "archive_path": archive_path }),
            )),
        },

        Commands::Library { action } => match action {
            LibraryCmd::List { kind } => {
                let mut m = Map::new();
                if let Some(k) = kind {
                    m.insert("kind".into(), json!(k));
                }
                Ok(("library.list".into(), Value::Object(m)))
            }
            LibraryCmd::Apply {
                avatar_id,
                template_id,
            } => Ok((
                "library.apply".into(),
                json!({ "avatar_id": avatar_id, "template_id": template_id }),
            )),
            LibraryCmd::Delete { id } => Ok(("library.delete".into(), json!({ "id": id }))),
        },

        Commands::Identity { action } => match action {
            IdentityCmd::Verify { id, tab_id } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("identity.verify".into(), Value::Object(m)))
            }
        },

        Commands::Agent { action } => match action {
            AgentCmd::Dom {
                id,
                tab_id,
                max_nodes,
            } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("max_nodes".into(), json!(max_nodes));
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("agent.dom_snapshot".into(), Value::Object(m)))
            }
            AgentCmd::Act {
                id,
                target,
                action,
                text,
                value,
                files,
                smooth,
                wait_actionable,
                timeout_ms,
                tab_id,
            } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                if !target.trim().is_empty() && target != "-" {
                    m.insert("target".into(), json!(target));
                }
                m.insert("action".into(), json!(action));
                if let Some(t) = text {
                    m.insert("text".into(), json!(t));
                }
                if let Some(v) = value {
                    m.insert("value".into(), json!(v));
                }
                if !files.is_empty() {
                    m.insert("files".into(), json!(files));
                }
                if smooth {
                    m.insert("smooth".into(), json!(true));
                }
                if wait_actionable {
                    m.insert("wait_actionable".into(), json!(true));
                }
                if let Some(tms) = timeout_ms {
                    m.insert("timeout_ms".into(), json!(tms));
                }
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("agent.act".into(), Value::Object(m)))
            }
            AgentCmd::ScrollWheel {
                avatar_id,
                x,
                y,
                delta_x,
                delta_y,
                smooth,
                tab_id,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                if let Some(v) = x {
                    m.insert("x".into(), json!(v));
                }
                if let Some(v) = y {
                    m.insert("y".into(), json!(v));
                }
                if let Some(v) = delta_x {
                    m.insert("delta_x".into(), json!(v));
                }
                if let Some(v) = delta_y {
                    m.insert("delta_y".into(), json!(v));
                }
                if let Some(sm) = smooth {
                    m.insert("smooth".into(), json!(sm));
                }
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("agent.scroll_wheel".into(), Value::Object(m)))
            }
        },

        Commands::Storage { action } => match action {
            StorageCmd::Get { id, tab_id } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("storage.get".into(), Value::Object(m)))
            }
            StorageCmd::Set {
                id,
                key,
                value,
                kind,
                tab_id,
            } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("key".into(), json!(key));
                m.insert("value".into(), json!(value));
                m.insert("kind".into(), json!(kind.as_str()));
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("storage.set".into(), Value::Object(m)))
            }
            StorageCmd::ClearData {
                avatar_id,
                cookies,
                cache,
                storage,
                origin,
                tab_id,
            } => {
                let (clear_cookies, clear_cache, clear_storage) =
                    if !cookies && !cache && !storage {
                        (true, true, false)
                    } else {
                        (cookies, cache, storage)
                    };
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                m.insert("clear_cookies".into(), json!(clear_cookies));
                m.insert("clear_cache".into(), json!(clear_cache));
                m.insert("clear_storage".into(), json!(clear_storage));
                if let Some(orig) = origin {
                    m.insert("origin".into(), json!(orig));
                }
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("storage.clear_browsing_data".into(), Value::Object(m)))
            }
        },

        Commands::Prefs { action } => match action {
            PrefsCmd::Get {
                avatar_id,
                dot_path,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                if let Some(dp) = dot_path {
                    m.insert("dot_path".into(), json!(dp));
                }
                Ok(("prefs.get".into(), Value::Object(m)))
            }
            PrefsCmd::Set {
                avatar_id,
                homepage,
                download_dir,
                spellcheck,
                do_not_track,
                accept_languages,
                autofill,
                password_manager,
                translate,
                custom,
                patch_json,
            } => {
                let mut patch: ChromiumPrefsPatch = if let Some(raw_json) = patch_json {
                    serde_json::from_str(&raw_json)
                        .map_err(|e| (2, format!("invalid --patch-json: {e}")))?
                } else {
                    ChromiumPrefsPatch::default()
                };
                if let Some(v) = homepage {
                    patch.homepage = Some(v);
                }
                if let Some(v) = download_dir {
                    patch.download_dir = Some(v);
                }
                if let Some(v) = spellcheck {
                    patch.spellcheck_enabled = Some(v);
                }
                if let Some(v) = do_not_track {
                    patch.do_not_track = Some(v);
                }
                if let Some(v) = accept_languages {
                    patch.accept_languages = Some(v);
                }
                if let Some(v) = autofill {
                    patch.autofill_enabled = Some(v);
                }
                if let Some(v) = password_manager {
                    patch.password_manager_enabled = Some(v);
                }
                if let Some(v) = translate {
                    patch.translate_enabled = Some(v);
                }
                let custom_map = parse_pref_custom_entries(&custom).map_err(|e| (2, e))?;
                for (k, v) in custom_map {
                    patch.custom_paths.insert(k, v);
                }
                let patch_val = serde_json::to_value(patch).map_err(|e| (1, e.to_string()))?;
                Ok((
                    "prefs.set".into(),
                    json!({ "avatar_id": avatar_id, "patch": patch_val }),
                ))
            }
        },

        Commands::Home { action } => match action {
            HomeCmd::Deconstruct { avatar, source_dir } => {
                if avatar.is_none() && source_dir.is_none() {
                    return Err((
                        2,
                        "specify either --avatar <ID> or --source-dir <PATH>".into(),
                    ));
                }
                let mut m = Map::new();
                if let Some(a) = avatar {
                    m.insert("avatar_id".into(), json!(a));
                }
                if let Some(d) = source_dir {
                    m.insert("source_dir".into(), json!(d));
                }
                Ok(("home.deconstruct".into(), Value::Object(m)))
            }
            HomeCmd::Transplant {
                target_avatar_id,
                source_avatar,
                source_dir,
                slices,
                force,
            } => {
                if source_avatar.is_none() && source_dir.is_none() {
                    return Err((
                        2,
                        "specify either --source-avatar <ID> or --source-dir <PATH>".into(),
                    ));
                }
                let parsed = parse_home_slices(&slices).map_err(|e| (2, e))?;
                if parsed.is_empty() {
                    return Err((2, "at least one slice must be specified".into()));
                }
                let mut m = Map::new();
                m.insert("target_avatar_id".into(), json!(target_avatar_id));
                m.insert("slices".into(), json!(parsed));
                if force {
                    m.insert("force".into(), json!(true));
                }
                if let Some(sa) = source_avatar {
                    m.insert("source_avatar_id".into(), json!(sa));
                }
                if let Some(sd) = source_dir {
                    m.insert("source_dir".into(), json!(sd));
                }
                Ok(("home.transplant".into(), Value::Object(m)))
            }
        },

        Commands::Cache { action } => match action {
            CacheCmd::Clear { id } => Ok(("cache.clear".into(), json!({ "id": id }))),
            CacheCmd::List {
                avatar_id,
                origin,
                tab_id,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                if let Some(o) = origin {
                    m.insert("origin".into(), json!(o));
                }
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("storage.cache_list".into(), Value::Object(m)))
            }
            CacheCmd::Put {
                avatar_id,
                cache_name,
                url,
                body,
                status,
                content_type,
                tab_id,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                m.insert("cache_name".into(), json!(cache_name));
                m.insert("url".into(), json!(url));
                m.insert("body".into(), json!(body));
                m.insert("status".into(), json!(status));
                m.insert("content_type".into(), json!(content_type));
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("storage.cache_put".into(), Value::Object(m)))
            }
            CacheCmd::Delete {
                avatar_id,
                cache_name,
                url,
                tab_id,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                m.insert("cache_name".into(), json!(cache_name));
                m.insert("url".into(), json!(url));
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("storage.cache_delete".into(), Value::Object(m)))
            }
        },

        Commands::Indexeddb { action } => match action {
            IndexeddbCmd::List {
                avatar_id,
                origin,
                tab_id,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                if let Some(o) = origin {
                    m.insert("origin".into(), json!(o));
                }
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("storage.indexeddb_list".into(), Value::Object(m)))
            }
        },

        Commands::Network { action } => match action {
            NetworkCmd::Har {
                avatar_id,
                out: _,
                tab_id,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("network.export_har".into(), Value::Object(m)))
            }
        },

        Commands::Page { action } => match action {
            PageCmd::Pdf {
                avatar_id,
                out: _,
                landscape,
                no_background,
                tab_id,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                m.insert("landscape".into(), json!(landscape));
                m.insert("print_background".into(), json!(!no_background));
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("page.pdf".into(), Value::Object(m)))
            }
            PageCmd::WaitFor {
                avatar_id,
                wait_until,
                selector,
                text,
                url_contains,
                wait_script,
                timeout_ms,
                tab_id,
            } => {
                if wait_until.is_none()
                    && selector.is_none()
                    && text.is_none()
                    && url_contains.is_none()
                    && wait_script.is_none()
                {
                    return Err((
                        2,
                        "specify at least one of --wait-until, --selector, --text, --url-contains, or --wait-script".into(),
                    ));
                }
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                m.insert("timeout_ms".into(), json!(timeout_ms));
                if let Some(wu) = wait_until {
                    m.insert("wait_until".into(), json!(wu));
                }
                if let Some(s) = selector {
                    m.insert("selector".into(), json!(s));
                }
                if let Some(t) = text {
                    m.insert("text".into(), json!(t));
                }
                if let Some(u) = url_contains {
                    m.insert("url_contains".into(), json!(u));
                }
                if let Some(ws) = wait_script {
                    m.insert("wait_script".into(), json!(ws));
                }
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("page.wait_for".into(), Value::Object(m)))
            }
            PageCmd::Scroll {
                avatar_id,
                x,
                y,
                delta_x,
                delta_y,
                selector,
                tab_id,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                if let Some(v) = x {
                    m.insert("x".into(), json!(v));
                }
                if let Some(v) = y {
                    m.insert("y".into(), json!(v));
                }
                if let Some(v) = delta_x {
                    m.insert("delta_x".into(), json!(v));
                }
                if let Some(v) = delta_y {
                    m.insert("delta_y".into(), json!(v));
                }
                if let Some(s) = selector {
                    m.insert("selector".into(), json!(s));
                }
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("page.scroll".into(), Value::Object(m)))
            }
            PageCmd::EmulateMedia {
                avatar_id,
                media,
                color_scheme,
                reduced_motion,
                tab_id,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                if let Some(v) = media {
                    m.insert("media".into(), json!(v));
                }
                if let Some(v) = color_scheme {
                    m.insert("color_scheme".into(), json!(v));
                }
                if let Some(v) = reduced_motion {
                    m.insert("reduced_motion".into(), json!(v));
                }
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("page.emulate_media".into(), Value::Object(m)))
            }
            PageCmd::SetDownloadDir {
                avatar_id,
                download_path,
            } => Ok((
                "page.set_download_dir".into(),
                json!({ "avatar_id": avatar_id, "download_path": download_path }),
            )),
            PageCmd::Markdown {
                avatar_id,
                strip_mode,
                selector,
                max_bytes,
                include_frames,
                prefer_content_negotiation,
                tab_id,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                if let Some(sm) = strip_mode {
                    m.insert("strip_mode".into(), json!(sm));
                }
                if let Some(sel) = selector {
                    m.insert("selector".into(), json!(sel));
                }
                if let Some(mb) = max_bytes {
                    m.insert("max_bytes".into(), json!(mb));
                }
                if include_frames {
                    m.insert("include_frames".into(), json!(true));
                }
                if prefer_content_negotiation {
                    m.insert("prefer_content_negotiation".into(), json!(true));
                }
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("page.markdown".into(), Value::Object(m)))
            }
            PageCmd::SemanticTree {
                avatar_id,
                max_bytes,
                no_urls,
                tab_id,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                m.insert("include_urls".into(), json!(!no_urls));
                if let Some(mb) = max_bytes {
                    m.insert("max_bytes".into(), json!(mb));
                }
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("page.semantic_tree".into(), Value::Object(m)))
            }
            PageCmd::State { avatar_id, tab_id } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("page.state".into(), Value::Object(m)))
            }
            PageCmd::StructuredData { avatar_id, tab_id } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("page.structured_data".into(), Value::Object(m)))
            }
            PageCmd::Mirror {
                avatar_id,
                out_dir,
                max_assets,
                tab_id,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                if let Some(od) = out_dir {
                    m.insert("out_dir".into(), json!(od));
                }
                if let Some(ma) = max_assets {
                    m.insert("max_assets".into(), json!(ma));
                }
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("page.mirror_capture".into(), Value::Object(m)))
            }
            PageCmd::HandleDialog {
                avatar_id,
                accept,
                prompt_text,
                arm_upcoming,
                tab_id,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                if let Some(acc) = accept {
                    m.insert("accept".into(), json!(acc));
                }
                if let Some(pt) = prompt_text {
                    m.insert("prompt_text".into(), json!(pt));
                }
                if arm_upcoming {
                    m.insert("arm_upcoming".into(), json!(true));
                }
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("page.handle_dialog".into(), Value::Object(m)))
            }
            PageCmd::WebmcpList { avatar_id, tab_id } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("page.webmcp_list".into(), Value::Object(m)))
            }
            PageCmd::WebmcpCall {
                avatar_id,
                tool_name,
                arguments_json,
                tab_id,
            } => {
                let arguments: Value = serde_json::from_str(&arguments_json)
                    .map_err(|e| (2, format!("invalid --arguments-json: {e}")))?;
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                m.insert("tool_name".into(), json!(tool_name));
                m.insert("arguments".into(), arguments);
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("page.webmcp_call".into(), Value::Object(m)))
            }
            PageCmd::TimePump {
                avatar_id,
                dt_ms,
                frames,
                reseed,
                tab_id,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                if let Some(dt) = dt_ms {
                    m.insert("dt_ms".into(), json!(dt));
                }
                if let Some(f) = frames {
                    m.insert("frames".into(), json!(f));
                }
                if let Some(rs) = reseed {
                    m.insert("reseed".into(), json!(rs));
                }
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("page.time_pump".into(), Value::Object(m)))
            }
        },

        Commands::Fast { action } => match action {
            FastCmd::Fetch {
                url,
                mode,
                strip_mode,
                max_bytes,
                no_prefer_markdown,
                user_agent,
                proxy,
                allow_private,
                easylist,
                easylist_rules,
                session,
                rate_limit_ms,
                insecure_tls,
                timeout_ms,
            } => {
                let mut m = Map::new();
                m.insert("url".into(), json!(url));
                if let Some(md) = mode {
                    m.insert("mode".into(), json!(md));
                }
                if let Some(sm) = strip_mode {
                    m.insert("strip_mode".into(), json!(sm));
                }
                if let Some(mb) = max_bytes {
                    m.insert("max_bytes".into(), json!(mb));
                }
                m.insert("prefer_markdown".into(), json!(!no_prefer_markdown));
                if let Some(ua) = user_agent {
                    m.insert("user_agent".into(), json!(ua));
                }
                if let Some(px) = proxy {
                    m.insert("proxy_url".into(), json!(px));
                }
                m.insert("block_private_networks".into(), json!(!allow_private));
                if easylist {
                    m.insert("easylist_enabled".into(), json!(true));
                }
                if !easylist_rules.is_empty() {
                    let clean: Vec<String> = easylist_rules
                        .into_iter()
                        .map(|r| r.trim().to_string())
                        .filter(|r| !r.is_empty())
                        .collect();
                    if !clean.is_empty() {
                        m.insert("easylist_rules".into(), json!(clean));
                    }
                }
                if let Some(sid) = session {
                    m.insert("session_id".into(), json!(sid));
                }
                if let Some(rl) = rate_limit_ms {
                    m.insert("rate_limit_ms".into(), json!(rl));
                }
                if insecure_tls {
                    m.insert("insecure_tls".into(), json!(true));
                }
                if let Some(tms) = timeout_ms {
                    m.insert("timeout_ms".into(), json!(tms));
                }
                Ok(("fast.fetch".into(), Value::Object(m)))
            }
            FastCmd::SessionList => Ok(("fast.session_list".into(), json!({}))),
            FastCmd::SessionClear { session } => {
                let mut m = Map::new();
                if let Some(sid) = session {
                    m.insert("session_id".into(), json!(sid));
                }
                Ok(("fast.session_clear".into(), Value::Object(m)))
            }
        },

        Commands::Bidi { action } => match action {
            BidiCmd::Status { avatar_id } => {
                Ok(("bidi.status".into(), json!({ "avatar_id": avatar_id })))
            }
            BidiCmd::Raw {
                avatar_id,
                method,
                params,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                m.insert("method".into(), json!(method));
                if let Some(raw_params) = params {
                    let parsed: Value = serde_json::from_str(&raw_params)
                        .map_err(|e| (2, format!("invalid --params JSON: {e}")))?;
                    m.insert("params".into(), parsed);
                }
                Ok(("bidi.raw".into(), Value::Object(m)))
            }
        },

        Commands::Proxy { action } => match action {
            ProxyCmd::Seclusion { id, offline } => Ok((
                "proxy.seclusion".into(),
                json!({ "id": id, "offline": offline }),
            )),
            ProxyCmd::Traffic { id, limit } => {
                Ok(("proxy.traffic".into(), json!({ "id": id, "limit": limit })))
            }
            ProxyCmd::ClearTraffic { avatar_id } => {
                Ok(("proxy.traffic_clear".into(), json!({ "avatar_id": avatar_id })))
            }
            ProxyCmd::HostOverrides {
                avatar_id,
                entries,
                clear,
            } => {
                let map = if clear {
                    BTreeMap::new()
                } else {
                    parse_host_override_entries(&entries).map_err(|e| (2, e))?
                };
                Ok((
                    "proxy.set_host_overrides".into(),
                    json!({ "avatar_id": avatar_id, "host_overrides": map }),
                ))
            }
            ProxyCmd::BlockedHosts {
                avatar_id,
                hosts,
                clear,
            } => {
                let list: Vec<String> = if clear {
                    Vec::new()
                } else {
                    hosts
                        .into_iter()
                        .map(|h| h.trim().to_string())
                        .filter(|h| !h.is_empty())
                        .collect()
                };
                Ok((
                    "proxy.set_blocked_hosts".into(),
                    json!({ "avatar_id": avatar_id, "blocked_hosts": list }),
                ))
            }
            ProxyCmd::Latency {
                avatar_id,
                latency_ms,
            } => Ok((
                "proxy.set_latency".into(),
                json!({ "avatar_id": avatar_id, "latency_ms": latency_ms }),
            )),
            ProxyCmd::ResourceBlock {
                avatar_id,
                types,
                clear,
            } => {
                let list: Vec<String> = if clear {
                    Vec::new()
                } else {
                    types
                        .into_iter()
                        .map(|t| t.trim().to_string())
                        .filter(|t| !t.is_empty())
                        .collect()
                };
                Ok((
                    "proxy.set_resource_block".into(),
                    json!({ "avatar_id": avatar_id, "blocked_resource_types": list }),
                ))
            }
            ProxyCmd::SsrfGuard {
                avatar_id,
                block_private,
                cidrs,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                m.insert("block_private_networks".into(), json!(block_private));
                if !cidrs.is_empty() {
                    let clean: Vec<String> = cidrs
                        .into_iter()
                        .map(|c| c.trim().to_string())
                        .filter(|c| !c.is_empty())
                        .collect();
                    m.insert("blocked_cidrs".into(), json!(clean));
                }
                Ok(("proxy.set_ssrf_guard".into(), Value::Object(m)))
            }
            ProxyCmd::Easylist {
                avatar_id,
                enable,
                disable,
                rules,
                builtin_trackers,
            } => {
                let enabled = if enable {
                    true
                } else if disable {
                    false
                } else {
                    return Err((2, "specify either --enable or --disable".into()));
                };
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                m.insert("enabled".into(), json!(enabled));
                if !rules.is_empty() {
                    let clean: Vec<String> = rules
                        .into_iter()
                        .map(|r| r.trim().to_string())
                        .filter(|r| !r.is_empty())
                        .collect();
                    if !clean.is_empty() {
                        m.insert("rules".into(), json!(clean));
                    }
                }
                if builtin_trackers {
                    m.insert("use_builtin_trackers".into(), json!(true));
                }
                Ok(("proxy.set_easylist".into(), Value::Object(m)))
            }
            ProxyCmd::RateLimit {
                avatar_id,
                delay_ms,
                burst,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                m.insert("host_rate_limit_ms".into(), json!(delay_ms));
                if let Some(b) = burst {
                    m.insert("host_rate_limit_burst".into(), json!(b));
                }
                Ok(("proxy.set_rate_limit".into(), Value::Object(m)))
            }
            ProxyCmd::AddRule { .. } => unreachable!("handled above"),
        },

        Commands::Snapshot { action } => match action {
            SnapshotCmd::Freeze {
                id,
                name,
                no_files,
                notes,
            } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("include_files".into(), json!(!no_files));
                m.insert("notes".into(), json!(notes));
                if let Some(n) = name {
                    m.insert("name".into(), json!(n));
                }
                Ok(("snapshot.freeze".into(), Value::Object(m)))
            }
            SnapshotCmd::List { avatar } => {
                let mut m = Map::new();
                if let Some(a) = avatar {
                    m.insert("avatar_id".into(), json!(a));
                }
                Ok(("snapshot.list".into(), Value::Object(m)))
            }
            SnapshotCmd::Restore { snap_id } => {
                Ok(("snapshot.restore".into(), json!({ "snapshot_id": snap_id })))
            }
            SnapshotCmd::Delete { snap_id } => {
                Ok(("snapshot.delete".into(), json!({ "snapshot_id": snap_id })))
            }
            SnapshotCmd::Diff {
                snapshot_a,
                snapshot_b,
            } => Ok((
                "snapshot.diff".into(),
                json!({ "snapshot_a": snapshot_a, "snapshot_b": snapshot_b }),
            )),
            SnapshotCmd::HotFreeze {
                id,
                name,
                include_files,
            } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("include_files".into(), json!(include_files));
                if let Some(n) = name {
                    m.insert("name".into(), json!(n));
                }
                Ok(("snapshot.hot_freeze".into(), Value::Object(m)))
            }
            SnapshotCmd::HotThaw { id, snapshot_id } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                if let Some(sid) = snapshot_id {
                    m.insert("snapshot_id".into(), json!(sid));
                }
                Ok(("snapshot.hot_thaw".into(), Value::Object(m)))
            }
            SnapshotCmd::VisualDiff {
                image_a,
                image_b,
                avatar_id,
            } => {
                let encode_or_raw = |input: String| -> std::result::Result<String, (i32, String)> {
                    if Path::new(&input).is_file() {
                        let bytes = std::fs::read(&input).map_err(|e| {
                            (1, format!("failed to read image file '{input}': {e}"))
                        })?;
                        Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
                    } else {
                        Ok(input)
                    }
                };
                let a_b64 = encode_or_raw(image_a)?;
                let b_b64 = encode_or_raw(image_b)?;
                let mut m = Map::new();
                m.insert("image_a_base64".into(), json!(a_b64));
                m.insert("image_b_base64".into(), json!(b_b64));
                if let Some(aid) = avatar_id {
                    m.insert("avatar_id".into(), json!(aid));
                }
                Ok(("snapshot.visual_diff".into(), Value::Object(m)))
            }
        },

        Commands::Pack { action } => match action {
            PackCmd::Export {
                id,
                out_path,
                password,
                components,
                no_files,
            } => {
                let parsed = parse_components(&components).map_err(|e| (2, e))?;
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("out_path".into(), json!(out_path));
                m.insert("components".into(), json!(parsed));
                m.insert("include_home_files".into(), json!(!no_files));
                if let Some(pw) = password {
                    m.insert("password".into(), json!(pw));
                }
                Ok(("pack.export".into(), Value::Object(m)))
            }
            PackCmd::Import {
                pack_path,
                password,
                into,
            } => {
                let mut m = Map::new();
                m.insert("pack_path".into(), json!(pack_path));
                if let Some(pw) = password {
                    m.insert("password".into(), json!(pw));
                }
                if let Some(aid) = into {
                    m.insert("into_avatar_id".into(), json!(aid));
                }
                Ok(("pack.import".into(), Value::Object(m)))
            }
        },

        Commands::Debug { action } => match action {
            DebugCmd::Screenshot { .. } => unreachable!("handled above"),
            DebugCmd::Click {
                id,
                x,
                y,
                button,
                tab_id,
            } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("x".into(), json!(x));
                m.insert("y".into(), json!(y));
                m.insert("button".into(), json!(button));
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("agent.click".into(), Value::Object(m)))
            }
            DebugCmd::Type { id, text, tab_id } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("text".into(), json!(text));
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("agent.type".into(), Value::Object(m)))
            }
            DebugCmd::Key { id, key, tab_id } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("key".into(), json!(key));
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("agent.key".into(), Value::Object(m)))
            }
            DebugCmd::Eval { id, expr, tab_id } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("expression".into(), json!(expr));
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("debug.eval".into(), Value::Object(m)))
            }
            DebugCmd::ReplacePage {
                id,
                html_or_file,
                tab_id,
            } => {
                let html = if Path::new(&html_or_file).is_file() {
                    std::fs::read_to_string(&html_or_file).map_err(|e| {
                        (1, format!("failed to read HTML file '{html_or_file}': {e}"))
                    })?
                } else {
                    html_or_file
                };
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("html".into(), json!(html));
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("debug.replace_page".into(), Value::Object(m)))
            }
            DebugCmd::Procs { id } => Ok(("debug.procs".into(), json!({ "id": id }))),
            DebugCmd::Suspend { id } => Ok(("debug.suspend".into(), json!({ "id": id }))),
            DebugCmd::Resume { id } => Ok(("debug.resume".into(), json!({ "id": id }))),
            DebugCmd::Modules { id, pid } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                if let Some(p) = pid {
                    m.insert("pid".into(), json!(p));
                }
                Ok(("debug.modules".into(), Value::Object(m)))
            }
            DebugCmd::MemoryMap { id, pid, limit } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("limit".into(), json!(limit));
                if let Some(p) = pid {
                    m.insert("pid".into(), json!(p));
                }
                Ok(("debug.memory_map".into(), Value::Object(m)))
            }
            DebugCmd::ReadMemory {
                id,
                hex_addr,
                size,
                pid,
            } => {
                let cleaned = hex_addr
                    .trim()
                    .trim_start_matches("0x")
                    .trim_start_matches("0X");
                if u64::from_str_radix(cleaned, 16).is_err() {
                    return Err((
                        2,
                        format!("invalid hex memory address '{hex_addr}' (example: 0x7ff60000)"),
                    ));
                }
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("address".into(), json!(hex_addr));
                m.insert("size".into(), json!(size));
                if let Some(p) = pid {
                    m.insert("pid".into(), json!(p));
                }
                Ok(("debug.read_memory".into(), Value::Object(m)))
            }
            DebugCmd::SearchMemory {
                id,
                query,
                hex,
                pid,
                max_matches,
            } => {
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("query".into(), json!(query));
                m.insert("hex_mode".into(), json!(hex));
                m.insert("max_matches".into(), json!(max_matches));
                if let Some(p) = pid {
                    m.insert("pid".into(), json!(p));
                }
                Ok(("debug.search_memory".into(), Value::Object(m)))
            }
            DebugCmd::Metrics { avatar_id } => {
                Ok(("debug.metrics".into(), json!({ "avatar_id": avatar_id })))
            }
            DebugCmd::ExtractStrings {
                avatar_id,
                pid,
                min_len,
                max_results,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                m.insert("min_len".into(), json!(min_len));
                m.insert("max_results".into(), json!(max_results));
                if let Some(p) = pid {
                    m.insert("pid".into(), json!(p));
                }
                Ok(("debug.extract_strings".into(), Value::Object(m)))
            }
            DebugCmd::InpageDevtools {
                avatar_id,
                enable,
                persist,
                tab_id,
            } => {
                let mut m = Map::new();
                m.insert("avatar_id".into(), json!(avatar_id));
                if let Some(en) = enable {
                    m.insert("enable".into(), json!(en));
                }
                if persist {
                    m.insert("persist".into(), json!(true));
                }
                if let Some(tid) = tab_id {
                    m.insert("tab_id".into(), json!(tid));
                }
                Ok(("debug.toggle_inpage_devtools".into(), Value::Object(m)))
            }
        },

        Commands::Route { action } => match action {
            RouteCmd::List => Ok(("route.list".into(), json!({}))),
            RouteCmd::Add {
                name,
                scheme,
                host,
                avatar,
                path,
                priority,
                action,
                no_auto_launch,
            } => {
                if action != "avatar" && action != "ask" {
                    return Err((
                        2,
                        format!("invalid route action '{action}' (expected 'avatar' or 'ask')"),
                    ));
                }
                if action == "avatar" && avatar.is_none() {
                    return Err((
                        2,
                        "missing --avatar <ID> (required when --action is 'avatar')".into(),
                    ));
                }
                let mut rule = ProtocolRouteRule::default();
                rule.name = name;
                rule.scheme = scheme;
                rule.host_pattern = host;
                rule.path_pattern = path;
                rule.priority = priority;
                rule.action = action;
                rule.target_avatar_id = avatar;
                rule.auto_launch = !no_auto_launch;
                let val = serde_json::to_value(rule).map_err(|e| (1, e.to_string()))?;
                Ok(("route.upsert".into(), val))
            }
            RouteCmd::Delete { id } => Ok(("route.delete".into(), json!({ "id": id }))),
            RouteCmd::Pending => Ok(("route.pending_list".into(), json!({}))),
            RouteCmd::ResolvePending {
                pending_id,
                avatar,
                remember,
                dismiss,
            } => {
                let mut m = Map::new();
                m.insert("pending_id".into(), json!(pending_id));
                m.insert("remember_host_rule".into(), json!(remember));
                m.insert("dismiss".into(), json!(dismiss));
                if let Some(a) = avatar {
                    m.insert("avatar_id".into(), json!(a));
                }
                Ok(("route.resolve_pending".into(), Value::Object(m)))
            }
        },

        Commands::Protocol { action } => match action {
            ProtocolCmd::Status { scheme } => {
                Ok(("protocol.status".into(), json!({ "scheme": scheme })))
            }
            ProtocolCmd::Register { scheme, cli_path } => {
                let mut m = Map::new();
                m.insert("scheme".into(), json!(scheme));
                if let Some(cp) = cli_path {
                    m.insert("cli_path".into(), json!(cp));
                }
                Ok(("protocol.register".into(), Value::Object(m)))
            }
            ProtocolCmd::Unregister { scheme } => {
                Ok(("protocol.unregister".into(), json!({ "scheme": scheme })))
            }
        },

        Commands::Window { action } => match action {
            WindowCmd::List => Ok(("window.list".into(), json!({}))),
            WindowCmd::Arrange { mode, avatars } => {
                let mut m = Map::new();
                m.insert("mode".into(), json!(mode.as_str()));
                if !avatars.is_empty() {
                    m.insert("avatar_ids".into(), json!(avatars));
                }
                Ok(("window.arrange".into(), Value::Object(m)))
            }
        },

        Commands::Raw {
            command,
            params_json,
        } => {
            let params: Value = serde_json::from_str(&params_json)
                .map_err(|e| (2, format!("invalid --params-json: {e}")))?;
            Ok((command, params))
        }

        Commands::Daemon { .. } | Commands::Dispatch { .. } => unreachable!("handled above"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_core_subcommands_and_global_flags() {
        let c1 = Cli::try_parse_from([
            "avk",
            "--json",
            "--server",
            "http://127.0.0.1:17890",
            "avatar",
            "create-preset",
            "Agent-1",
            "--preset",
            "agent_headed",
        ])
        .unwrap();
        assert!(c1.json);
        assert_eq!(c1.server.as_deref(), Some("http://127.0.0.1:17890"));
        let (cmd, params) = build_single_pumen(c1.command).unwrap();
        assert_eq!(cmd, "preset.create");
        assert_eq!(params["name"], "Agent-1");
        assert_eq!(params["preset"], "agent_headed");

        let c2 = Cli::try_parse_from([
            "avk",
            "proxy",
            "seclusion",
            "av-1",
            "--offline",
            "true",
        ])
        .unwrap();
        let (cmd2, params2) = build_single_pumen(c2.command).unwrap();
        assert_eq!(cmd2, "proxy.seclusion");
        assert_eq!(params2["offline"], true);

        let c3 = Cli::try_parse_from([
            "avk",
            "avatar",
            "swap",
            "target-1",
            "source-1",
            "--components",
            "identity,network,cookies",
        ])
        .unwrap();
        let (cmd3, params3) = build_single_pumen(c3.command).unwrap();
        assert_eq!(cmd3, "avatar.swap_components");
        assert_eq!(params3["components"].as_array().unwrap().len(), 3);

        let c4 = Cli::try_parse_from(["avk", "debug", "type", "av-1", "hello world"]).unwrap();
        let (cmd4, params4) = build_single_pumen(c4.command).unwrap();
        assert_eq!(cmd4, "agent.type");
        assert_eq!(params4["text"], "hello world");

        let c5 = Cli::try_parse_from([
            "avk",
            "raw",
            "journal.list",
            "--params-json",
            "{\"limit\":10}",
        ])
        .unwrap();
        let (cmd5, params5) = build_single_pumen(c5.command).unwrap();
        assert_eq!(cmd5, "journal.list");
        assert_eq!(params5["limit"], 10);

        let c6 = Cli::try_parse_from(["avk", "raw", "ping", "--params-json", "{invalid"]).unwrap();
        let err = build_single_pumen(c6.command).unwrap_err();
        assert_eq!(err.0, 2);

        let c7 = Cli::try_parse_from([
            "avk",
            "daemon",
            "--port",
            "17890",
            "--tier",
            "readonly",
        ])
        .unwrap();
        assert!(matches!(c7.command, Commands::Daemon { port: 17890, .. }));

        let c8 = Cli::try_parse_from([
            "avk",
            "bookmark",
            "add",
            "av-1",
            "Rust",
            "https://www.rust-lang.org/",
            "--folder",
            "bookmark_bar/Dev",
        ])
        .unwrap();
        let (cmd8, params8) = build_single_pumen(c8.command).unwrap();
        assert_eq!(cmd8, "bookmark.add");
        assert_eq!(params8["folder"], "bookmark_bar/Dev");

        let c9 = Cli::try_parse_from(["avk", "history", "av-1", "--query", "docs"]).unwrap();
        let (cmd9, params9) = build_single_pumen(c9.command).unwrap();
        assert_eq!(cmd9, "history.list");
        assert_eq!(params9["query"], "docs");

        let c10 = Cli::try_parse_from(["avk", "extension", "list", "av-1"]).unwrap();
        let (cmd10, _) = build_single_pumen(c10.command).unwrap();
        assert_eq!(cmd10, "extension.list");

        let c11 = Cli::try_parse_from(["avk", "cookie", "export-netscape", "av-1"]).unwrap();
        let (cmd11, _) = build_single_pumen(c11.command).unwrap();
        assert_eq!(cmd11, "cookie.export_netscape");

        let c12 = Cli::try_parse_from([
            "avk",
            "library",
            "apply",
            "av-1",
            "tpl:id:win11-chrome",
        ])
        .unwrap();
        let (cmd12, params12) = build_single_pumen(c12.command).unwrap();
        assert_eq!(cmd12, "library.apply");
        assert_eq!(params12["avatar_id"], "av-1");
        assert_eq!(params12["template_id"], "tpl:id:win11-chrome");

        let c13 = Cli::try_parse_from(["avk", "identity", "verify", "av-1"]).unwrap();
        let (cmd13, _) = build_single_pumen(c13.command).unwrap();
        assert_eq!(cmd13, "identity.verify");

        let c14 = Cli::try_parse_from([
            "avk",
            "agent",
            "act",
            "av-1",
            "e1",
            "type",
            "--text",
            "hello",
        ])
        .unwrap();
        let (cmd14, params14) = build_single_pumen(c14.command).unwrap();
        assert_eq!(cmd14, "agent.act");
        assert_eq!(params14["target"], "e1");
        assert_eq!(params14["action"], "type");
        assert_eq!(params14["text"], "hello");

        let c15 = Cli::try_parse_from(["avk", "takeover", "discover-profiles"]).unwrap();
        let (cmd15, _) = build_single_pumen(c15.command).unwrap();
        assert_eq!(cmd15, "takeover.discover_profiles");

        let c16 = Cli::try_parse_from(["avk", "snapshot", "diff", "snap-a", "snap-b"]).unwrap();
        let (cmd16, params16) = build_single_pumen(c16.command).unwrap();
        assert_eq!(cmd16, "snapshot.diff");
        assert_eq!(params16["snapshot_a"], "snap-a");
        assert_eq!(params16["snapshot_b"], "snap-b");

        let c17 = Cli::try_parse_from([
            "avk",
            "debug",
            "search-memory",
            "av-1",
            "41 56 4b",
            "--hex",
        ])
        .unwrap();
        let (cmd17, params17) = build_single_pumen(c17.command).unwrap();
        assert_eq!(cmd17, "debug.search_memory");
        assert_eq!(params17["hex_mode"], true);

        let c18 = Cli::try_parse_from(["avk", "kernel", "install", "chromium"]).unwrap();
        let (cmd18, params18) = build_single_pumen(c18.command).unwrap();
        assert_eq!(cmd18, "kernel.install_start");
        assert_eq!(params18["target"], "chromium");

        let c19 = Cli::try_parse_from(["avk", "kernel", "install-status"]).unwrap();
        let (cmd19, _) = build_single_pumen(c19.command).unwrap();
        assert_eq!(cmd19, "kernel.install_status");

        // Wave 3 subcommand parsing assertions
        let c20 = Cli::try_parse_from([
            "avk",
            "prefs",
            "get",
            "av-1",
            "--dot-path",
            "browser.show_home_button",
        ])
        .unwrap();
        let (cmd20, p20) = build_single_pumen(c20.command).unwrap();
        assert_eq!(cmd20, "prefs.get");
        assert_eq!(p20["avatar_id"], "av-1");
        assert_eq!(p20["dot_path"], "browser.show_home_button");

        let c21 = Cli::try_parse_from([
            "avk",
            "prefs",
            "set",
            "av-1",
            "--homepage",
            "https://avalokite.local/",
            "--do-not-track",
            "true",
            "--set",
            "browser.show_home_button=true",
        ])
        .unwrap();
        let (cmd21, p21) = build_single_pumen(c21.command).unwrap();
        assert_eq!(cmd21, "prefs.set");
        assert_eq!(p21["patch"]["homepage"], "https://avalokite.local/");
        assert_eq!(p21["patch"]["do_not_track"], true);
        assert_eq!(p21["patch"]["custom_paths"]["browser.show_home_button"], true);

        let c22 = Cli::try_parse_from(["avk", "home", "deconstruct", "--avatar", "av-1"]).unwrap();
        let (cmd22, p22) = build_single_pumen(c22.command).unwrap();
        assert_eq!(cmd22, "home.deconstruct");
        assert_eq!(p22["avatar_id"], "av-1");

        let c23 = Cli::try_parse_from([
            "avk",
            "home",
            "transplant",
            "av-2",
            "--source-avatar",
            "av-1",
            "--slices",
            "bookmarks,preferences",
        ])
        .unwrap();
        let (cmd23, p23) = build_single_pumen(c23.command).unwrap();
        assert_eq!(cmd23, "home.transplant");
        assert_eq!(p23["target_avatar_id"], "av-2");
        assert_eq!(p23["slices"].as_array().unwrap().len(), 2);

        let c24 = Cli::try_parse_from([
            "avk",
            "avatar",
            "batch-clone",
            "av-1",
            "--count",
            "3",
            "--name-prefix",
            "Clone",
        ])
        .unwrap();
        let (cmd24, p24) = build_single_pumen(c24.command).unwrap();
        assert_eq!(cmd24, "avatar.batch_clone");
        assert_eq!(p24["count"], 3);
        assert_eq!(p24["copy_data"], true);

        let c25 = Cli::try_parse_from(["avk", "avatar", "batch-launch", "av-1,av-2"]).unwrap();
        let (cmd25, p25) = build_single_pumen(c25.command).unwrap();
        assert_eq!(cmd25, "avatar.batch_launch");
        assert_eq!(p25["avatar_ids"].as_array().unwrap().len(), 2);

        let c26 = Cli::try_parse_from(["avk", "avatar", "batch-stop", "av-1", "av-2"]).unwrap();
        let (cmd26, p26) = build_single_pumen(c26.command).unwrap();
        assert_eq!(cmd26, "avatar.batch_stop");
        assert_eq!(p26["avatar_ids"].as_array().unwrap().len(), 2);

        let c27 = Cli::try_parse_from([
            "avk",
            "cache",
            "put",
            "av-1",
            "--cache-name",
            "v1",
            "--url",
            "http://127.0.0.1/a",
            "--body",
            "ok",
        ])
        .unwrap();
        let (cmd27, p27) = build_single_pumen(c27.command).unwrap();
        assert_eq!(cmd27, "storage.cache_put");
        assert_eq!(p27["cache_name"], "v1");

        let c28 = Cli::try_parse_from(["avk", "cache", "list", "av-1"]).unwrap();
        let (cmd28, _) = build_single_pumen(c28.command).unwrap();
        assert_eq!(cmd28, "storage.cache_list");

        let c29 = Cli::try_parse_from([
            "avk",
            "cache",
            "delete",
            "av-1",
            "--cache-name",
            "v1",
            "--url",
            "http://127.0.0.1/a",
        ])
        .unwrap();
        let (cmd29, _) = build_single_pumen(c29.command).unwrap();
        assert_eq!(cmd29, "storage.cache_delete");

        let c30 = Cli::try_parse_from(["avk", "indexeddb", "list", "av-1"]).unwrap();
        let (cmd30, _) = build_single_pumen(c30.command).unwrap();
        assert_eq!(cmd30, "storage.indexeddb_list");

        let c31 = Cli::try_parse_from(["avk", "network", "har", "av-1"]).unwrap();
        let (cmd31, _) = build_single_pumen(c31.command).unwrap();
        assert_eq!(cmd31, "network.export_har");

        let c32 = Cli::try_parse_from(["avk", "page", "pdf", "av-1", "--landscape"]).unwrap();
        let (cmd32, p32) = build_single_pumen(c32.command).unwrap();
        assert_eq!(cmd32, "page.pdf");
        assert_eq!(p32["landscape"], true);
        assert_eq!(p32["print_background"], true);

        let c33 = Cli::try_parse_from([
            "avk",
            "page",
            "wait-for",
            "av-1",
            "--selector",
            "#ready",
            "--timeout-ms",
            "3000",
        ])
        .unwrap();
        let (cmd33, p33) = build_single_pumen(c33.command).unwrap();
        assert_eq!(cmd33, "page.wait_for");
        assert_eq!(p33["selector"], "#ready");

        let c34 = Cli::try_parse_from(["avk", "page", "scroll", "av-1", "--y", "500"]).unwrap();
        let (cmd34, p34) = build_single_pumen(c34.command).unwrap();
        assert_eq!(cmd34, "page.scroll");
        assert_eq!(p34["y"], 500.0);

        let c35 = Cli::try_parse_from([
            "avk",
            "page",
            "emulate-media",
            "av-1",
            "--media",
            "print",
            "--color-scheme",
            "dark",
        ])
        .unwrap();
        let (cmd35, p35) = build_single_pumen(c35.command).unwrap();
        assert_eq!(cmd35, "page.emulate_media");
        assert_eq!(p35["color_scheme"], "dark");

        let c36 = Cli::try_parse_from([
            "avk",
            "proxy",
            "host-overrides",
            "av-1",
            "--map",
            "virtual.avk.local=127.0.0.1:8080",
        ])
        .unwrap();
        let (cmd36, p36) = build_single_pumen(c36.command).unwrap();
        assert_eq!(cmd36, "proxy.set_host_overrides");
        assert_eq!(p36["host_overrides"]["virtual.avk.local"], "127.0.0.1:8080");

        let c37 = Cli::try_parse_from([
            "avk",
            "proxy",
            "blocked-hosts",
            "av-1",
            "--hosts",
            "*.ads.test,tracker.test",
        ])
        .unwrap();
        let (cmd37, p37) = build_single_pumen(c37.command).unwrap();
        assert_eq!(cmd37, "proxy.set_blocked_hosts");
        assert_eq!(p37["blocked_hosts"].as_array().unwrap().len(), 2);

        let c38 = Cli::try_parse_from(["avk", "proxy", "latency", "av-1", "120"]).unwrap();
        let (cmd38, p38) = build_single_pumen(c38.command).unwrap();
        assert_eq!(cmd38, "proxy.set_latency");
        assert_eq!(p38["latency_ms"], 120);

        let c39 = Cli::try_parse_from(["avk", "proxy", "clear-traffic", "av-1"]).unwrap();
        let (cmd39, _) = build_single_pumen(c39.command).unwrap();
        assert_eq!(cmd39, "proxy.traffic_clear");

        let c40 = Cli::try_parse_from(["avk", "debug", "metrics", "av-1"]).unwrap();
        let (cmd40, _) = build_single_pumen(c40.command).unwrap();
        assert_eq!(cmd40, "debug.metrics");

        let c41 = Cli::try_parse_from([
            "avk",
            "debug",
            "extract-strings",
            "av-1",
            "--min-len",
            "8",
            "--max-results",
            "50",
        ])
        .unwrap();
        let (cmd41, p41) = build_single_pumen(c41.command).unwrap();
        assert_eq!(cmd41, "debug.extract_strings");
        assert_eq!(p41["min_len"], 8);
        assert_eq!(p41["max_results"], 50);

        let c42 = Cli::try_parse_from([
            "avk",
            "extension",
            "install-archive",
            "av-1",
            r"C:\Temp\demo.crx",
        ])
        .unwrap();
        let (cmd42, p42) = build_single_pumen(c42.command).unwrap();
        assert_eq!(cmd42, "extension.install_archive");
        assert_eq!(p42["avatar_id"], "av-1");
        assert_eq!(p42["archive_path"], r"C:\Temp\demo.crx");

        let c43 = Cli::try_parse_from(["avk", "storage", "clear-data", "av-1"]).unwrap();
        let (cmd43, p43) = build_single_pumen(c43.command).unwrap();
        assert_eq!(cmd43, "storage.clear_browsing_data");
        assert_eq!(p43["avatar_id"], "av-1");
        assert_eq!(p43["clear_cookies"], true);
        assert_eq!(p43["clear_cache"], true);
        assert_eq!(p43["clear_storage"], false);

        let c44 = Cli::try_parse_from([
            "avk",
            "storage",
            "clear-data",
            "av-1",
            "--cookies",
            "--storage",
            "--origin",
            "http://127.0.0.1:8080",
        ])
        .unwrap();
        let (cmd44, p44) = build_single_pumen(c44.command).unwrap();
        assert_eq!(cmd44, "storage.clear_browsing_data");
        assert_eq!(p44["avatar_id"], "av-1");
        assert_eq!(p44["clear_cookies"], true);
        assert_eq!(p44["clear_cache"], false);
        assert_eq!(p44["clear_storage"], true);
        assert_eq!(p44["origin"], "http://127.0.0.1:8080");

        // Universal browser takeover + recipe subcommands
        let c45 = Cli::try_parse_from([
            "avk",
            "takeover",
            "probe-binary",
            r"C:\Browsers\360se.exe",
        ])
        .unwrap();
        let (cmd45, p45) = build_single_pumen(c45.command).unwrap();
        assert_eq!(cmd45, "takeover.probe_binary");
        assert_eq!(p45["path"], r"C:\Browsers\360se.exe");

        let c46 = Cli::try_parse_from([
            "avk",
            "takeover",
            "live-probe",
            r"C:\Program Files\Example\browser.exe",
            "--isolate-env-dirs",
        ])
        .unwrap();
        let (cmd46, p46) = build_single_pumen(c46.command).unwrap();
        assert_eq!(cmd46, "takeover.live_probe");
        assert_eq!(p46["executable_path"], r"C:\Program Files\Example\browser.exe");
        assert_eq!(p46["isolate_env_dirs"], true);

        let c47 = Cli::try_parse_from([
            "avk",
            "recipe",
            "upsert",
            r#"{"id":"custom:cli","name":"CLI Browser"}"#,
        ])
        .unwrap();
        let (cmd47, p47) = build_single_pumen(c47.command).unwrap();
        assert_eq!(cmd47, "recipe.upsert");
        assert_eq!(p47["recipe"]["id"], "custom:cli");

        let c48 = Cli::try_parse_from(["avk", "recipe", "delete", "custom:cli"]).unwrap();
        let (cmd48, p48) = build_single_pumen(c48.command).unwrap();
        assert_eq!(cmd48, "recipe.delete");
        assert_eq!(p48["id"], "custom:cli");

        let c49 = Cli::try_parse_from(["avk", "recipe", "mobile-uas"]).unwrap();
        let (cmd49, _) = build_single_pumen(c49.command).unwrap();
        assert_eq!(cmd49, "recipe.mobile_ua_presets");

        // Wave 4 subcommand parsing assertions (doctor, env-keys, gateway, script, page/agent/proxy/snapshot/debug)
        let c50 = Cli::try_parse_from(["avk", "doctor"]).unwrap();
        let (cmd50, _) = build_single_pumen(c50.command).unwrap();
        assert_eq!(cmd50, "system.doctor");

        let c51 = Cli::try_parse_from(["avk", "env-keys"]).unwrap();
        let (cmd51, _) = build_single_pumen(c51.command).unwrap();
        assert_eq!(cmd51, "system.env_keys");

        let c52 = Cli::try_parse_from(["avk", "gateway", "endpoints", "--avatar-id", "av-1"]).unwrap();
        let (cmd52, p52) = build_single_pumen(c52.command).unwrap();
        assert_eq!(cmd52, "gateway.endpoints");
        assert_eq!(p52["avatar_id"], "av-1");

        let c53 = Cli::try_parse_from([
            "avk",
            "script",
            "record-start",
            "--avatar-id",
            "av-1",
            "--name",
            "login-flow",
            "--description",
            "demo",
        ])
        .unwrap();
        let (cmd53, p53) = build_single_pumen(c53.command).unwrap();
        assert_eq!(cmd53, "script.record_start");
        assert_eq!(p53["avatar_id"], "av-1");
        assert_eq!(p53["name"], "login-flow");

        let c54 = Cli::try_parse_from(["avk", "script", "record-stop", "--save", "true"]).unwrap();
        let (cmd54, p54) = build_single_pumen(c54.command).unwrap();
        assert_eq!(cmd54, "script.record_stop");
        assert_eq!(p54["save"], true);

        let c55 = Cli::try_parse_from(["avk", "script", "list"]).unwrap();
        let (cmd55, _) = build_single_pumen(c55.command).unwrap();
        assert_eq!(cmd55, "script.list");

        let c56 = Cli::try_parse_from([
            "avk",
            "script",
            "export",
            "scr-1",
            "--format",
            "python",
            "--pumen-port",
            "17999",
        ])
        .unwrap();
        let (cmd56, p56) = build_single_pumen(c56.command).unwrap();
        assert_eq!(cmd56, "script.export");
        assert_eq!(p56["id"], "scr-1");
        assert_eq!(p56["format"], "python");
        assert_eq!(p56["pumen_port"], 17999);

        let c57 = Cli::try_parse_from([
            "avk",
            "script",
            "run",
            "scr-1",
            "--avatar-id",
            "av-2",
            "--read-only",
            "--stop-on-error",
            "false",
        ])
        .unwrap();
        let (cmd57, p57) = build_single_pumen(c57.command).unwrap();
        assert_eq!(cmd57, "script.run");
        assert_eq!(p57["id"], "scr-1");
        assert_eq!(p57["avatar_id"], "av-2");
        assert_eq!(p57["read_only"], true);
        assert_eq!(p57["stop_on_error"], false);

        let c58 = Cli::try_parse_from(["avk", "script", "delete", "scr-1"]).unwrap();
        let (cmd58, p58) = build_single_pumen(c58.command).unwrap();
        assert_eq!(cmd58, "script.delete");
        assert_eq!(p58["id"], "scr-1");

        let c59 = Cli::try_parse_from([
            "avk",
            "page",
            "markdown",
            "av-1",
            "--strip-mode",
            "clutter",
            "--selector",
            "main",
            "--max-bytes",
            "16384",
            "--include-frames",
        ])
        .unwrap();
        let (cmd59, p59) = build_single_pumen(c59.command).unwrap();
        assert_eq!(cmd59, "page.markdown");
        assert_eq!(p59["avatar_id"], "av-1");
        assert_eq!(p59["strip_mode"], "clutter");
        assert_eq!(p59["selector"], "main");
        assert_eq!(p59["max_bytes"], 16384);
        assert_eq!(p59["include_frames"], true);

        let c60 = Cli::try_parse_from(["avk", "page", "structured-data", "av-1"]).unwrap();
        let (cmd60, p60) = build_single_pumen(c60.command).unwrap();
        assert_eq!(cmd60, "page.structured_data");
        assert_eq!(p60["avatar_id"], "av-1");

        let c61 = Cli::try_parse_from([
            "avk",
            "page",
            "mirror",
            "av-1",
            "--out-dir",
            r"C:\Temp\mirror",
            "--max-assets",
            "32",
        ])
        .unwrap();
        let (cmd61, p61) = build_single_pumen(c61.command).unwrap();
        assert_eq!(cmd61, "page.mirror_capture");
        assert_eq!(p61["max_assets"], 32);

        let c62 = Cli::try_parse_from([
            "avk",
            "page",
            "handle-dialog",
            "av-1",
            "--accept",
            "true",
            "--prompt-text",
            "yes",
            "--arm-upcoming",
        ])
        .unwrap();
        let (cmd62, p62) = build_single_pumen(c62.command).unwrap();
        assert_eq!(cmd62, "page.handle_dialog");
        assert_eq!(p62["accept"], true);
        assert_eq!(p62["prompt_text"], "yes");
        assert_eq!(p62["arm_upcoming"], true);

        let c63 = Cli::try_parse_from(["avk", "page", "webmcp-list", "av-1"]).unwrap();
        let (cmd63, _) = build_single_pumen(c63.command).unwrap();
        assert_eq!(cmd63, "page.webmcp_list");

        let c64 = Cli::try_parse_from([
            "avk",
            "page",
            "webmcp-call",
            "av-1",
            "search",
            "--arguments-json",
            "{\"q\":\"rust\"}",
        ])
        .unwrap();
        let (cmd64, p64) = build_single_pumen(c64.command).unwrap();
        assert_eq!(cmd64, "page.webmcp_call");
        assert_eq!(p64["tool_name"], "search");
        assert_eq!(p64["arguments"]["q"], "rust");

        let c65 = Cli::try_parse_from([
            "avk",
            "page",
            "time-pump",
            "av-1",
            "--dt-ms",
            "16",
            "--frames",
            "5",
            "--reseed",
            "99",
        ])
        .unwrap();
        let (cmd65, p65) = build_single_pumen(c65.command).unwrap();
        assert_eq!(cmd65, "page.time_pump");
        assert_eq!(p65["dt_ms"], 16.0);
        assert_eq!(p65["frames"], 5);
        assert_eq!(p65["reseed"], 99);

        let c66 = Cli::try_parse_from([
            "avk",
            "page",
            "wait-for",
            "av-1",
            "--wait-until",
            "settled",
            "--wait-script",
            "window.__ready === true",
        ])
        .unwrap();
        let (cmd66, p66) = build_single_pumen(c66.command).unwrap();
        assert_eq!(cmd66, "page.wait_for");
        assert_eq!(p66["wait_until"], "settled");
        assert_eq!(p66["wait_script"], "window.__ready === true");

        let c67 = Cli::try_parse_from(["avk", "tab", "activate", "av-1", "tab-42"]).unwrap();
        let (cmd67, p67) = build_single_pumen(c67.command).unwrap();
        assert_eq!(cmd67, "tab.activate");
        assert_eq!(p67["avatar_id"], "av-1");
        assert_eq!(p67["tab_id"], "tab-42");

        let c68 = Cli::try_parse_from([
            "avk",
            "agent",
            "scroll-wheel",
            "av-1",
            "--delta-y",
            "400",
            "--smooth",
            "true",
        ])
        .unwrap();
        let (cmd68, p68) = build_single_pumen(c68.command).unwrap();
        assert_eq!(cmd68, "agent.scroll_wheel");
        assert_eq!(p68["delta_y"], 400.0);
        assert_eq!(p68["smooth"], true);

        let c69 = Cli::try_parse_from([
            "avk",
            "agent",
            "act",
            "av-1",
            "#sel",
            "select_option",
            "--value",
            "opt2",
            "--smooth",
            "--wait-actionable",
            "--timeout-ms",
            "4000",
        ])
        .unwrap();
        let (cmd69, p69) = build_single_pumen(c69.command).unwrap();
        assert_eq!(cmd69, "agent.act");
        assert_eq!(p69["value"], "opt2");
        assert_eq!(p69["smooth"], true);
        assert_eq!(p69["wait_actionable"], true);
        assert_eq!(p69["timeout_ms"], 4000);

        let c70 = Cli::try_parse_from([
            "avk",
            "proxy",
            "resource-block",
            "av-1",
            "--types",
            "image,font",
        ])
        .unwrap();
        let (cmd70, p70) = build_single_pumen(c70.command).unwrap();
        assert_eq!(cmd70, "proxy.set_resource_block");
        assert_eq!(p70["blocked_resource_types"], json!(["image", "font"]));

        let c71 = Cli::try_parse_from([
            "avk",
            "proxy",
            "ssrf-guard",
            "av-1",
            "--block-private",
            "true",
            "--cidrs",
            "10.0.0.0/8,192.168.0.0/16",
        ])
        .unwrap();
        let (cmd71, p71) = build_single_pumen(c71.command).unwrap();
        assert_eq!(cmd71, "proxy.set_ssrf_guard");
        assert_eq!(p71["block_private_networks"], true);
        assert_eq!(p71["blocked_cidrs"], json!(["10.0.0.0/8", "192.168.0.0/16"]));

        let c72 = Cli::try_parse_from(["avk", "snapshot", "visual-diff", "QUFB", "QkJC"]).unwrap();
        let (cmd72, p72) = build_single_pumen(c72.command).unwrap();
        assert_eq!(cmd72, "snapshot.visual_diff");
        assert_eq!(p72["image_a_base64"], "QUFB");
        assert_eq!(p72["image_b_base64"], "QkJC");

        let c73 = Cli::try_parse_from([
            "avk",
            "debug",
            "inpage-devtools",
            "av-1",
            "--enable",
            "true",
            "--persist",
        ])
        .unwrap();
        let (cmd73, p73) = build_single_pumen(c73.command).unwrap();
        assert_eq!(cmd73, "debug.toggle_inpage_devtools");
        assert_eq!(p73["enable"], true);
        assert_eq!(p73["persist"], true);

        let c74 = Cli::try_parse_from([
            "avk",
            "debug",
            "screenshot",
            "av-1",
            "out.jpg",
            "--format",
            "jpeg",
            "--quality",
            "85",
        ])
        .unwrap();
        assert!(matches!(
            c74.command,
            Commands::Debug {
                action: DebugCmd::Screenshot {
                    quality: Some(85),
                    ..
                }
            }
        ));
    }

    #[test]
    fn cli_parses_route_a_subcommands() {
        // 1. avk fast fetch
        let f1 = Cli::try_parse_from([
            "avk",
            "fast",
            "fetch",
            "https://example.org/docs",
            "--mode",
            "structured",
            "--strip-mode",
            "shell",
            "--max-bytes",
            "32768",
            "--no-prefer-markdown",
            "--proxy",
            "http://127.0.0.1:8080",
            "--allow-private",
            "--easylist",
            "--session",
            "sess-alpha",
            "--rate-limit-ms",
            "250",
            "--insecure-tls",
        ])
        .unwrap();
        let (cmd_f1, pf1) = build_single_pumen(f1.command).unwrap();
        assert_eq!(cmd_f1, "fast.fetch");
        assert_eq!(pf1["url"], "https://example.org/docs");
        assert_eq!(pf1["mode"], "structured");
        assert_eq!(pf1["strip_mode"], "shell");
        assert_eq!(pf1["max_bytes"], 32768);
        assert_eq!(pf1["prefer_markdown"], false);
        assert_eq!(pf1["proxy_url"], "http://127.0.0.1:8080");
        assert_eq!(pf1["block_private_networks"], false);
        assert_eq!(pf1["easylist_enabled"], true);
        assert_eq!(pf1["session_id"], "sess-alpha");
        assert_eq!(pf1["rate_limit_ms"], 250);
        assert_eq!(pf1["insecure_tls"], true);

        // Default fast fetch preserves prefer_markdown=true & block_private_networks=true
        let f1_def = Cli::try_parse_from(["avk", "fast", "fetch", "https://example.org"]).unwrap();
        let (cmd_f1_def, pf1_def) = build_single_pumen(f1_def.command).unwrap();
        assert_eq!(cmd_f1_def, "fast.fetch");
        assert_eq!(pf1_def["prefer_markdown"], true);
        assert_eq!(pf1_def["block_private_networks"], true);

        // 2. avk fast session-list
        let f2 = Cli::try_parse_from(["avk", "fast", "session-list"]).unwrap();
        let (cmd_f2, pf2) = build_single_pumen(f2.command).unwrap();
        assert_eq!(cmd_f2, "fast.session_list");
        assert_eq!(pf2, json!({}));

        // 3. avk fast session-clear [--session ID]
        let f3 = Cli::try_parse_from(["avk", "fast", "session-clear", "--session", "sess-alpha"]).unwrap();
        let (cmd_f3, pf3) = build_single_pumen(f3.command).unwrap();
        assert_eq!(cmd_f3, "fast.session_clear");
        assert_eq!(pf3["session_id"], "sess-alpha");

        let f3_all = Cli::try_parse_from(["avk", "fast", "session-clear"]).unwrap();
        let (cmd_f3_all, pf3_all) = build_single_pumen(f3_all.command).unwrap();
        assert_eq!(cmd_f3_all, "fast.session_clear");
        assert!(pf3_all.get("session_id").is_none());

        // 4. avk bidi status & avk bidi raw
        let b1 = Cli::try_parse_from(["avk", "bidi", "status", "av-1"]).unwrap();
        let (cmd_b1, pb1) = build_single_pumen(b1.command).unwrap();
        assert_eq!(cmd_b1, "bidi.status");
        assert_eq!(pb1["avatar_id"], "av-1");

        let b2 = Cli::try_parse_from([
            "avk",
            "bidi",
            "raw",
            "av-1",
            "browsingContext.getTree",
            "--params",
            "{\"maxDepth\":2}",
        ])
        .unwrap();
        let (cmd_b2, pb2) = build_single_pumen(b2.command).unwrap();
        assert_eq!(cmd_b2, "bidi.raw");
        assert_eq!(pb2["avatar_id"], "av-1");
        assert_eq!(pb2["method"], "browsingContext.getTree");
        assert_eq!(pb2["params"]["maxDepth"], 2);

        let b2_bad = Cli::try_parse_from([
            "avk",
            "bidi",
            "raw",
            "av-1",
            "session.status",
            "--params",
            "{bad-json",
        ])
        .unwrap();
        assert_eq!(build_single_pumen(b2_bad.command).unwrap_err().0, 2);

        // 5. avk page semantic-tree, page state, and page markdown --prefer-content-negotiation
        let p1 = Cli::try_parse_from([
            "avk",
            "page",
            "semantic-tree",
            "av-1",
            "--max-bytes",
            "8192",
            "--no-urls",
        ])
        .unwrap();
        let (cmd_p1, pp1) = build_single_pumen(p1.command).unwrap();
        assert_eq!(cmd_p1, "page.semantic_tree");
        assert_eq!(pp1["avatar_id"], "av-1");
        assert_eq!(pp1["max_bytes"], 8192);
        assert_eq!(pp1["include_urls"], false);

        let p2 = Cli::try_parse_from(["avk", "page", "state", "av-1"]).unwrap();
        let (cmd_p2, pp2) = build_single_pumen(p2.command).unwrap();
        assert_eq!(cmd_p2, "page.state");
        assert_eq!(pp2["avatar_id"], "av-1");

        let p3 = Cli::try_parse_from([
            "avk",
            "page",
            "markdown",
            "av-1",
            "--prefer-content-negotiation",
        ])
        .unwrap();
        let (cmd_p3, pp3) = build_single_pumen(p3.command).unwrap();
        assert_eq!(cmd_p3, "page.markdown");
        assert_eq!(pp3["prefer_content_negotiation"], true);

        // 6. avk proxy easylist (--enable|--disable) and proxy rate-limit
        let x1 = Cli::try_parse_from([
            "avk",
            "proxy",
            "easylist",
            "av-1",
            "--enable",
            "--rules",
            "||ads.example.com^",
            "||tracker.example.com^$script,image",
            "--builtin-trackers",
        ])
        .unwrap();
        let (cmd_x1, px1) = build_single_pumen(x1.command).unwrap();
        assert_eq!(cmd_x1, "proxy.set_easylist");
        assert_eq!(px1["avatar_id"], "av-1");
        assert_eq!(px1["enabled"], true);
        assert_eq!(
            px1["rules"],
            json!(["||ads.example.com^", "||tracker.example.com^$script,image"])
        );
        assert_eq!(px1["use_builtin_trackers"], true);

        let x1_dis = Cli::try_parse_from(["avk", "proxy", "easylist", "av-1", "--disable"]).unwrap();
        let (cmd_x1_dis, px1_dis) = build_single_pumen(x1_dis.command).unwrap();
        assert_eq!(cmd_x1_dis, "proxy.set_easylist");
        assert_eq!(px1_dis["enabled"], false);

        // Both --enable and --disable together must fail parsing
        assert!(Cli::try_parse_from([
            "avk",
            "proxy",
            "easylist",
            "av-1",
            "--enable",
            "--disable",
        ])
        .is_err());

        let x2 = Cli::try_parse_from([
            "avk",
            "proxy",
            "rate-limit",
            "av-1",
            "--delay-ms",
            "300",
            "--burst",
            "4",
        ])
        .unwrap();
        let (cmd_x2, px2) = build_single_pumen(x2.command).unwrap();
        assert_eq!(cmd_x2, "proxy.set_rate_limit");
        assert_eq!(px2["avatar_id"], "av-1");
        assert_eq!(px2["host_rate_limit_ms"], 300);
        assert_eq!(px2["host_rate_limit_burst"], 4);
    }

    #[test]
    fn find_sibling_gui_exe_resolves_avalokite_next_to_cli() {
        let cli_stub = PathBuf::from(r"C:\Avalokite\bin\avk.exe");
        let lower_gui = PathBuf::from(r"C:\Avalokite\bin\avalokite.exe");
        let title_gui = PathBuf::from(r"C:\Avalokite\bin\Avalokite.exe");

        assert!(find_sibling_gui_exe_with(&cli_stub, |_| false).is_none());
        assert_eq!(
            find_sibling_gui_exe_with(&cli_stub, |p| p == lower_gui).as_deref(),
            Some(lower_gui.as_path())
        );
        assert_eq!(
            find_sibling_gui_exe_with(&cli_stub, |p| p == title_gui).as_deref(),
            Some(title_gui.as_path())
        );
    }
}
