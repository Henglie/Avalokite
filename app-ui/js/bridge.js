/*
 * bridge.js - Dual-mode Pumen RPC client for Avalokite v0.0.2.
 *
 * Transport priority:
 *   1. Tauri v2 desktop bridge: window.__TAURI__.core.invoke('pumen_call', { command, params })
 *   2. Loopback Pumen HTTP daemon: POST http://127.0.0.1:17890/pumen
 *   3. Interactive Local Preview Mode (in-memory realistic hypervisor state for browser preview & Playwright UI verification)
 */

const PUMEN_HTTP_URL = 'http://127.0.0.1:17890/pumen';

let transportMode = 'detecting'; // 'tauri' | 'http' | 'preview'
let modeListeners = new Set();

function setMode(next) {
  if (transportMode === next) return;
  transportMode = next;
  for (const fn of modeListeners) {
    try {
      fn(next);
    } catch {
      // Isolate listener errors.
    }
  }
}

export function getBridgeMode() {
  return transportMode;
}

export function onBridgeModeChange(fn) {
  modeListeners.add(fn);
  return () => modeListeners.delete(fn);
}

function getTauriInvoke() {
  if (typeof window === 'undefined') return null;
  if (window.__TAURI__ && window.__TAURI__.core && typeof window.__TAURI__.core.invoke === 'function') {
    return window.__TAURI__.core.invoke;
  }
  if (window.__TAURI_INTERNALS__ && typeof window.__TAURI_INTERNALS__.invoke === 'function') {
    return window.__TAURI_INTERNALS__.invoke;
  }
  return null;
}

const VALID_CAPTURE_MODES = new Set(['none', 'monitor_black', 'exclude_transparent']);
let previewCaptureProtectionMode = 'none';

function buildPreviewCaptureStatus(mode) {
  const note = mode === 'exclude_transparent'
    ? 'Preview simulation: WDA_EXCLUDEFROMCAPTURE (0x11) active. In Desktop Tauri mode this calls Win32 SetWindowDisplayAffinity on Windows 10 2004+ with DWM enabled.'
    : mode === 'monitor_black'
      ? 'Preview simulation: WDA_MONITOR (0x01) active. Standard Windows capture APIs render this window as black.'
      : 'Preview simulation: WDA_NONE (0x00) — capture protection disabled.';
  return {
    hwnd: 0,
    requested_mode: mode,
    applied_mode: mode,
    dwm_enabled: true,
    degraded_to_monitor_black: false,
    supported: true,
    simulated: true,
    note,
  };
}

/**
 * Set Control Center self-window capture protection via zero-injection Win32 SetWindowDisplayAffinity.
 * @param {'none'|'monitor_black'|'exclude_transparent'} mode
 */
export async function setWindowCaptureProtection(mode = 'none') {
  const norm = String(mode || 'none').trim().toLowerCase();
  if (!VALID_CAPTURE_MODES.has(norm)) {
    throw new Error(`Unsupported capture protection mode: ${mode}`);
  }
  const invoke = getTauriInvoke();
  if (invoke) {
    return invoke('window_set_capture_protection', { mode: norm });
  }
  previewCaptureProtectionMode = norm;
  return buildPreviewCaptureStatus(norm);
}

/**
 * Query Control Center self-window capture protection status.
 */
export async function getWindowCaptureProtection() {
  const invoke = getTauriInvoke();
  if (invoke) {
    return invoke('window_get_capture_protection');
  }
  return buildPreviewCaptureStatus(previewCaptureProtectionMode);
}

function unwrapResponse(raw) {
  if (raw && typeof raw === 'object' && typeof raw.ok === 'boolean') {
    if (!raw.ok) {
      throw new Error(raw.error || 'Pumen command failed');
    }
    return raw.data;
  }
  return raw;
}

async function callHttp(command, params, timeoutMs = 1800) {
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), timeoutMs);
  try {
    const res = await fetch(PUMEN_HTTP_URL, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ command, params: params || {} }),
      signal: ctrl.signal,
    });
    const json = await res.json();
    return unwrapResponse(json);
  } finally {
    clearTimeout(timer);
  }
}

/**
 * Probe available backend transport once at startup.
 */
export async function detectBridge() {
  const invoke = getTauriInvoke();
  if (invoke) {
    setMode('tauri');
    return 'tauri';
  }
  try {
    await callHttp('ping', {}, 900);
    setMode('http');
    return 'http';
  } catch {
    setMode('preview');
    return 'preview';
  }
}

/**
 * Call any Pumen command. Returns unwrapped data payload or throws Error.
 */
export async function pumenCall(command, params = {}) {
  const invoke = getTauriInvoke();
  if (invoke) {
    setMode('tauri');
    const raw = await invoke('pumen_call', { command, params });
    return unwrapResponse(raw);
  }

  if (transportMode === 'detecting') {
    await detectBridge();
  }

  if (transportMode === 'http') {
    try {
      return await callHttp(command, params, 8000);
    } catch (err) {
      // Only fall back to preview if daemon is unreachable on ping/list; rethrow real command errors.
      if (err && (err.name === 'AbortError' || err.name === 'TypeError')) {
        setMode('preview');
        return executePreview(command, params);
      }
      throw err;
    }
  }

  return executePreview(command, params);
}

/* ───────────────────────── Interactive Local Preview Engine ───────────────────────── */

function uid(prefix = 'avk') {
  return `${prefix}-${Math.random().toString(16).slice(2, 10)}`;
}

function nowIso() {
  return new Date().toISOString();
}

function createPreviewStore() {
  const now = nowIso();
  const presets = [
    {
      kind: 'headless',
      id: 'headless',
      name_zh: '无头浏览器',
      name_en: 'Headless Browser',
      summary_zh: '纯后台无窗口运行（--headless=new），关闭多余扩展与音频，直出 CDP / MCP 接口，低资源占用。',
      summary_en: 'Pure headless Chromium (--headless=new), zero UI overhead, direct CDP/MCP endpoint.',
      target_use: 'automation / scraping / CI / lightweight AI tools',
    },
    {
      kind: 'agent_headed',
      id: 'agent_headed',
      name_zh: 'Agent 有头浏览器（不抢鼠）',
      name_en: 'Agent Headed (Non-Stealing)',
      summary_zh: '完整有头渲染管线，支持真实截图与 DOM/WebGL；默认无激活离屏运行、走 CDP Input 派发点击键入，绝不抢占用户鼠标与焦点。',
      summary_en: 'Full headed rendering & screenshot support, offscreen no-activate window, CDP Input dispatch (never steals user mouse/focus).',
      target_use: 'AI Agents / visual tasks / anti-headless sites',
    },
    {
      kind: 'bare_chromium',
      id: 'bare_chromium',
      name_zh: '单内核极简浏览器',
      name_en: 'Bare Chromium',
      summary_zh: '最简现代 Chromium 内核：禁用同步、翻译、崩溃上报、后台组件更新与冗余服务，极速冷启、纯净浏览。',
      summary_en: 'Minimal modern Chromium: disables sync, background networking, component updater, and telemetry for instant cold start.',
      target_use: 'clean browsing / fast testing / minimal footprint',
    },
    {
      kind: 'game_wasm',
      id: 'game_wasm',
      name_zh: '游戏 / WASM 优化浏览器',
      name_en: 'Game & WASM Optimized',
      summary_zh: '显式启用硬件 GPU 光栅化、WebGL2/WebGPU 与 WASM SIMD，关闭后台标签页降频与定时器节流。',
      summary_en: 'Hardware GPU rasterization, WebGL2/WebGPU, WASM SIMD, and disabled background tab throttling.',
      target_use: 'web games / WebGPU / heavy WASM workloads',
    },
  ];

  const matrix = [
    {
      kind: 'chromium',
      isolated_profile: true,
      headless: true,
      cdp_full_control: true,
      webdriver_bidi: false,
      proxy_per_avatar: true,
      ua_and_client_hints: true,
      extensions_unpacked: true,
      js_identity_shield: true,
      tier2_hook: true,
      semantic_snapshot: true,
      notes: '全功能形态：完整支持物理隔离、CDP 控制、Cookie/缓存/标签编辑、扩展挂载、字体 JS 遮蔽与语义快照。',
    },
    {
      kind: 'external_chromium',
      isolated_profile: true,
      headless: true,
      cdp_full_control: true,
      webdriver_bidi: false,
      proxy_per_avatar: true,
      ua_and_client_hints: true,
      extensions_unpacked: true,
      js_identity_shield: true,
      tier2_hook: true,
      semantic_snapshot: true,
      notes: '本机 Chrome / Edge / 便携 Chromium 接管：完整支持 CDP、代理与拆解；Chrome 127+ 离线 Cookie 受 ABE 限制，跨机请走 CDP。',
    },
    {
      kind: 'electron',
      isolated_profile: true,
      headless: false,
      cdp_full_control: true,
      webdriver_bidi: false,
      proxy_per_avatar: true,
      ua_and_client_hints: true,
      extensions_unpacked: false,
      js_identity_shield: true,
      tier2_hook: true,
      semantic_snapshot: true,
      notes: 'Electron/CEF 类浏览器形态：支持目录/环境隔离、CDP 调试口（视宿主开关而定）与本地微代理拦截。',
    },
    {
      kind: 'gecko',
      isolated_profile: true,
      headless: true,
      cdp_full_control: false,
      webdriver_bidi: true,
      proxy_per_avatar: true,
      ua_and_client_hints: true,
      extensions_unpacked: false,
      js_identity_shield: true,
      tier2_hook: false,
      semantic_snapshot: true,
      notes: 'Gecko / WebDriver BiDi 深度受控形态：通过 -profile 与 user.js 隔离配置，原生接入 W3C WebDriver BiDi（--remote-debugging-port）支持标签管理、Cookie 读写、前置脚本注入、JS 执行、截图与语义快照（不依赖 geckodriver）。',
    },
    {
      kind: 'webkit',
      isolated_profile: true,
      headless: false,
      cdp_full_control: false,
      webdriver_bidi: false,
      proxy_per_avatar: true,
      ua_and_client_hints: false,
      extensions_unpacked: false,
      js_identity_shield: false,
      tier2_hook: false,
      semantic_snapshot: false,
      notes: '跨引擎验证形态（Playwright Windows WebKit）：不支持扩展、不支持 CDP/BiDi 与可靠无头模式；可通过本地微代理注入慧眼浮窗。',
    },
  ];

  const matrixByKind = Object.fromEntries(matrix.map((m) => [m.kind, m]));

  const kernels = [
    {
      id: 'pw:chromium-1234',
      name: 'Playwright chromium-1234',
      kind: 'chromium',
      source: 'playwright',
      version: '1234',
      executable_path: 'C:\\Avalokite\\kernels\\chromium-1234\\chrome-win\\chrome.exe',
      install_dir: 'C:\\Avalokite\\kernels\\chromium-1234',
      recipe_id: 'universal-portable-chromium',
      verified: true,
      capabilities: matrixByKind.chromium,
    },
    {
      id: 'pw:firefox-1538',
      name: 'Playwright firefox-1538',
      kind: 'gecko',
      source: 'playwright',
      version: '1538',
      executable_path: 'C:\\Avalokite\\kernels\\firefox-1538\\firefox\\firefox.exe',
      install_dir: 'C:\\Avalokite\\kernels\\firefox-1538',
      recipe_id: 'firefox-gecko',
      verified: true,
      capabilities: matrixByKind.gecko,
    },
    {
      id: 'pw:webkit-2336',
      name: 'Playwright webkit-2336',
      kind: 'webkit',
      source: 'playwright',
      version: '2336',
      executable_path: 'C:\\Avalokite\\kernels\\webkit-2336\\Playwright.exe',
      install_dir: 'C:\\Avalokite\\kernels\\webkit-2336',
      recipe_id: 'webkit-playwright',
      verified: true,
      capabilities: matrixByKind.webkit,
    },
    {
      id: 'sys:chrome',
      name: 'Google Chrome (System)',
      kind: 'external_chromium',
      source: 'system',
      version: 'system',
      executable_path: 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe',
      install_dir: 'C:\\Program Files\\Google\\Chrome\\Application',
      recipe_id: 'chrome-installed',
      verified: true,
      capabilities: matrixByKind.external_chromium,
    },
    {
      id: 'sys:edge',
      name: 'Microsoft Edge (System)',
      kind: 'external_chromium',
      source: 'system',
      version: 'system',
      executable_path: 'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe',
      install_dir: 'C:\\Program Files (x86)\\Microsoft\\Edge\\Application',
      recipe_id: 'edge-installed',
      verified: true,
      capabilities: matrixByKind.external_chromium,
    },
    {
      id: 'sys:firefox',
      name: 'Mozilla Firefox (System)',
      kind: 'gecko',
      source: 'system',
      version: 'system',
      executable_path: 'C:\\Program Files\\Mozilla Firefox\\firefox.exe',
      install_dir: 'C:\\Program Files\\Mozilla Firefox',
      recipe_id: 'firefox-gecko',
      verified: true,
      capabilities: matrixByKind.gecko,
    },
    {
      id: 'sys:brave',
      name: 'Brave Browser',
      kind: 'external_chromium',
      source: 'system',
      version: 'system',
      executable_path: 'C:\\Program Files\\BraveSoftware\\Brave-Browser\\Application\\brave.exe',
      install_dir: 'C:\\Program Files\\BraveSoftware\\Brave-Browser\\Application',
      recipe_id: 'brave-browser',
      verified: true,
      capabilities: matrixByKind.external_chromium,
    },
    {
      id: 'sys:360se',
      name: '360安全浏览器 (360SE)',
      kind: 'external_chromium',
      source: 'system',
      version: 'system',
      executable_path: 'C:\\Users\\User\\AppData\\Roaming\\360se6\\Application\\360se.exe',
      install_dir: 'C:\\Users\\User\\AppData\\Roaming\\360se6\\Application',
      recipe_id: '360-se',
      verified: false,
      capabilities: matrixByKind.external_chromium,
    },
    {
      id: 'sys:360chrome',
      name: '360极速浏览器 (360Chrome)',
      kind: 'external_chromium',
      source: 'system',
      version: 'system',
      executable_path: 'C:\\Users\\User\\AppData\\Local\\360ChromeX\\Chrome\\Application\\360ChromeX.exe',
      install_dir: 'C:\\Users\\User\\AppData\\Local\\360ChromeX\\Chrome\\Application',
      recipe_id: '360-chrome',
      verified: false,
      capabilities: matrixByKind.external_chromium,
    },
    {
      id: 'sys:qqbrowser',
      name: 'QQ浏览器 (QQBrowser)',
      kind: 'external_chromium',
      source: 'system',
      version: 'system',
      executable_path: 'C:\\Program Files (x86)\\Tencent\\QQBrowser\\QQBrowser.exe',
      install_dir: 'C:\\Program Files (x86)\\Tencent\\QQBrowser',
      recipe_id: 'qq-browser',
      verified: false,
      capabilities: matrixByKind.external_chromium,
    },
    {
      id: 'sys:sogou',
      name: '搜狗高速浏览器 (SogouExplorer)',
      kind: 'external_chromium',
      source: 'system',
      version: 'system',
      executable_path: 'C:\\Users\\User\\AppData\\Local\\SogouExplorer\\SogouExplorer.exe',
      install_dir: 'C:\\Users\\User\\AppData\\Local\\SogouExplorer',
      recipe_id: 'sogou-explorer',
      verified: false,
      capabilities: matrixByKind.external_chromium,
    },
  ];

  const DEFAULT_MOBILE_CHROME_UA =
    'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36';

  const recipes = [
    // Universal category
    {
      id: 'universal-portable-chromium',
      name: '通用便携 / 单内核 Chromium（任意目录）',
      kernel_kind: 'external_chromium',
      category: 'universal',
      is_custom: false,
      description: '零假设接管任意解压目录的便携版 Chromium、Ungoogled Chromium、Cent、Supermium 或定制单内核可执行文件。',
      verification_status: 'verified',
      detect_exe_names: ['chrome.exe', 'chromium.exe', 'browser.exe'],
      default_install_paths: [],
      user_data_dir_flag: '--user-data-dir',
      cdp_port_flag: '--remote-debugging-port',
      proxy_flag: '--proxy-server',
      ua_flag: '--user-agent',
      extra_args: ['--no-first-run', '--no-default-browser-check'],
      isolate_env_dirs: false,
      recommend_local_proxy: false,
      recommend_tier2_hook: false,
      associated_schemes: ['http', 'https'],
      default_mobile_ua: DEFAULT_MOBILE_CHROME_UA,
      notes: '适合直接指定任意便携版 Chromium 可执行文件或解压目录，自动分配隔离居所与独立 CDP。',
    },
    {
      id: 'universal-dualcore-domestic',
      name: '通用国产双核浏览器（Chromium + 环境隔离）',
      kernel_kind: 'external_chromium',
      category: 'universal',
      is_custom: false,
      description: '针对双核（Blink + IE/Trident）国产浏览器通用模板：叠加 --user-data-dir 与 LOCALAPPDATA/APPDATA 环境隔离及本地微代理。',
      verification_status: 'experimental',
      detect_exe_names: [],
      default_install_paths: [],
      user_data_dir_flag: '--user-data-dir',
      cdp_port_flag: '--remote-debugging-port',
      proxy_flag: '--proxy-server',
      ua_flag: '--user-agent',
      extra_args: ['--no-first-run'],
      isolate_env_dirs: true,
      recommend_local_proxy: true,
      recommend_tier2_hook: false,
      associated_schemes: ['http', 'https'],
      default_mobile_ua: DEFAULT_MOBILE_CHROME_UA,
      notes: '若目标双核浏览器屏蔽远程调试口，仍可通过本地微代理与独立环境目录实现多开与 UA 改写。',
    },
    {
      id: 'electron-generic',
      name: '通用 Electron / CEF 类桌面客户端',
      kernel_kind: 'electron',
      category: 'universal',
      is_custom: false,
      description: '接管基于 Electron / CEF 打包的任意桌面壳应用，目录环境隔离 + 远程调试口 + 本地微代理。',
      verification_status: 'experimental',
      detect_exe_names: ['electron.exe'],
      default_install_paths: [],
      user_data_dir_flag: '--user-data-dir',
      cdp_port_flag: '--remote-debugging-port',
      proxy_flag: '--proxy-server',
      ua_flag: '--user-agent',
      extra_args: [],
      isolate_env_dirs: true,
      recommend_local_proxy: true,
      recommend_tier2_hook: false,
      associated_schemes: [],
      default_mobile_ua: DEFAULT_MOBILE_CHROME_UA,
      notes: '部分 Electron 客户端会忽略 CLI 调试参数，建议同时开启本地微代理与环境目录隔离。',
    },
    {
      id: 'webkit-playwright',
      name: 'Playwright WebKit（Windows 跨引擎验证）',
      kernel_kind: 'webkit',
      category: 'universal',
      is_custom: false,
      description: '基于 Playwright Windows WebKit 构建的轻量隔离实例，用于 Safari/WebKit 兼容性验证。',
      verification_status: 'verified',
      detect_exe_names: ['Playwright.exe'],
      default_install_paths: [],
      user_data_dir_flag: null,
      cdp_port_flag: null,
      proxy_flag: '--proxy',
      ua_flag: null,
      extra_args: [],
      isolate_env_dirs: true,
      recommend_local_proxy: false,
      recommend_tier2_hook: false,
      associated_schemes: [],
      default_mobile_ua: null,
      notes: 'Windows WebKit 构建不支持扩展、不支持 CDP。',
    },
    // Mainstream category
    {
      id: 'chrome-installed',
      name: 'Google Chrome（本机安装 / 便携版）',
      kernel_kind: 'external_chromium',
      category: 'mainstream',
      is_custom: false,
      description: '标准 Chromium 命令行隔离 + 完整 CDP 接管，支持 Cookie/标签/代理/扩展/脚本全量编辑。',
      verification_status: 'verified',
      detect_exe_names: ['chrome.exe'],
      default_install_paths: ['C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe'],
      user_data_dir_flag: '--user-data-dir',
      cdp_port_flag: '--remote-debugging-port',
      proxy_flag: '--proxy-server',
      ua_flag: '--user-agent',
      extra_args: ['--no-first-run', '--no-default-browser-check'],
      isolate_env_dirs: false,
      recommend_local_proxy: false,
      recommend_tier2_hook: false,
      associated_schemes: ['http', 'https'],
      default_mobile_ua: DEFAULT_MOBILE_CHROME_UA,
      notes: 'Chrome 127+ 启用 App-Bound Encryption (ABE)，跨机迁移登录态推荐走 CDP Cookie 导出导入。',
    },
    {
      id: 'edge-installed',
      name: 'Microsoft Edge（本机安装）',
      kernel_kind: 'external_chromium',
      category: 'mainstream',
      is_custom: false,
      description: '系统预装 Edge 隔离接管，完整支持 CDP、代理与扩展目录挂载。',
      verification_status: 'verified',
      detect_exe_names: ['msedge.exe'],
      default_install_paths: ['C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe'],
      user_data_dir_flag: '--user-data-dir',
      cdp_port_flag: '--remote-debugging-port',
      proxy_flag: '--proxy-server',
      ua_flag: '--user-agent',
      extra_args: ['--no-first-run', '--no-default-browser-check'],
      isolate_env_dirs: false,
      recommend_local_proxy: false,
      recommend_tier2_hook: false,
      associated_schemes: ['http', 'https'],
      default_mobile_ua: 'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36 EdgA/131.0.0.0',
      notes: 'Windows 10/11 开箱即用，支持无头与有头双模式。',
    },
    {
      id: 'firefox-gecko',
      name: 'Mozilla Firefox / Gecko',
      kernel_kind: 'gecko',
      category: 'mainstream',
      is_custom: false,
      description: '使用 -profile 独立目录 + -no-remote + 自动生成 user.js 配置代理与 UA。',
      verification_status: 'verified',
      detect_exe_names: ['firefox.exe', 'librewolf.exe', 'waterfox.exe'],
      default_install_paths: ['C:\\Program Files\\Mozilla Firefox\\firefox.exe'],
      user_data_dir_flag: '-profile',
      cdp_port_flag: null,
      proxy_flag: null,
      ua_flag: null,
      extra_args: ['-no-remote'],
      isolate_env_dirs: false,
      recommend_local_proxy: false,
      recommend_tier2_hook: false,
      associated_schemes: ['http', 'https'],
      default_mobile_ua: 'Mozilla/5.0 (Android 14; Mobile; rv:132.0) Gecko/132.0 Firefox/132.0',
      notes: 'Firefox 已废弃 CDP，远程自动化需 WebDriver BiDi；本适配器提供隔离分身、代理与 UA 配置。',
    },
    {
      id: 'brave-browser',
      name: 'Brave Browser',
      kernel_kind: 'external_chromium',
      category: 'mainstream',
      is_custom: false,
      description: '基于 Chromium 的隐私增强浏览器，完整兼容 --user-data-dir 与 CDP 调试接口。',
      verification_status: 'verified',
      detect_exe_names: ['brave.exe'],
      default_install_paths: ['C:\\Program Files\\BraveSoftware\\Brave-Browser\\Application\\brave.exe'],
      user_data_dir_flag: '--user-data-dir',
      cdp_port_flag: '--remote-debugging-port',
      proxy_flag: '--proxy-server',
      ua_flag: '--user-agent',
      extra_args: ['--no-first-run', '--no-default-browser-check'],
      isolate_env_dirs: false,
      recommend_local_proxy: false,
      recommend_tier2_hook: false,
      associated_schemes: ['http', 'https'],
      default_mobile_ua: DEFAULT_MOBILE_CHROME_UA,
      notes: '内置 Shields 屏蔽，完整支持 CDP 与扩展目录挂载。',
    },
    {
      id: 'vivaldi-browser',
      name: 'Vivaldi Browser',
      kernel_kind: 'external_chromium',
      category: 'mainstream',
      is_custom: false,
      description: '高可定制 Chromium 浏览器，支持独立配置目录多开与 CDP 自动化。',
      verification_status: 'verified',
      detect_exe_names: ['vivaldi.exe'],
      default_install_paths: ['%LOCALAPPDATA%\\Vivaldi\\Application\\vivaldi.exe'],
      user_data_dir_flag: '--user-data-dir',
      cdp_port_flag: '--remote-debugging-port',
      proxy_flag: '--proxy-server',
      ua_flag: '--user-agent',
      extra_args: ['--no-first-run'],
      isolate_env_dirs: false,
      recommend_local_proxy: false,
      recommend_tier2_hook: false,
      associated_schemes: ['http', 'https'],
      default_mobile_ua: DEFAULT_MOBILE_CHROME_UA,
      notes: '支持独立 User Data 隔离与完整扩展体系。',
    },
    {
      id: 'opera-browser',
      name: 'Opera / Opera GX',
      kernel_kind: 'external_chromium',
      category: 'mainstream',
      is_custom: false,
      description: 'Opera 及 Opera GX Chromium 浏览器隔离接管，支持多开、代理与 CDP。',
      verification_status: 'verified',
      detect_exe_names: ['opera.exe', 'launcher.exe'],
      default_install_paths: ['%LOCALAPPDATA%\\Programs\\Opera\\opera.exe'],
      user_data_dir_flag: '--user-data-dir',
      cdp_port_flag: '--remote-debugging-port',
      proxy_flag: '--proxy-server',
      ua_flag: '--user-agent',
      extra_args: ['--no-first-run'],
      isolate_env_dirs: false,
      recommend_local_proxy: false,
      recommend_tier2_hook: false,
      associated_schemes: ['http', 'https'],
      default_mobile_ua: DEFAULT_MOBILE_CHROME_UA,
      notes: '建议使用实际内核可执行文件 opera.exe 以避免 launcher 转发参数丢失。',
    },
    {
      id: 'portable-chromium',
      name: 'Ungoogled / 便携版 Chromium',
      kernel_kind: 'external_chromium',
      category: 'mainstream',
      is_custom: false,
      description: '接管便携版 Chromium 与 Ungoogled Chromium，极简纯净无后台同步。',
      verification_status: 'verified',
      detect_exe_names: ['chrome.exe', 'chromium.exe'],
      default_install_paths: [],
      user_data_dir_flag: '--user-data-dir',
      cdp_port_flag: '--remote-debugging-port',
      proxy_flag: '--proxy-server',
      ua_flag: '--user-agent',
      extra_args: ['--no-first-run', '--no-default-browser-check'],
      isolate_env_dirs: false,
      recommend_local_proxy: false,
      recommend_tier2_hook: false,
      associated_schemes: ['http', 'https'],
      default_mobile_ua: DEFAULT_MOBILE_CHROME_UA,
      notes: '适合拆解便携浏览器的 User Data 文件夹并导入为受管化身。',
    },
    {
      id: 'yandex-browser',
      name: 'Yandex Browser',
      kernel_kind: 'external_chromium',
      category: 'mainstream',
      is_custom: false,
      description: 'Yandex Chromium 浏览器独立目录隔离与代理接管。',
      verification_status: 'experimental',
      detect_exe_names: ['browser.exe'],
      default_install_paths: ['%LOCALAPPDATA%\\Yandex\\YandexBrowser\\Application\\browser.exe'],
      user_data_dir_flag: '--user-data-dir',
      cdp_port_flag: '--remote-debugging-port',
      proxy_flag: '--proxy-server',
      ua_flag: '--user-agent',
      extra_args: ['--no-first-run'],
      isolate_env_dirs: true,
      recommend_local_proxy: false,
      recommend_tier2_hook: false,
      associated_schemes: ['http', 'https'],
      default_mobile_ua: DEFAULT_MOBILE_CHROME_UA,
      notes: '建议开启环境目录隔离避免与默认用户配置冲突。',
    },
    // Domestic category
    {
      id: '360-se',
      name: '360安全浏览器 (360SE)',
      kernel_kind: 'external_chromium',
      category: 'domestic',
      is_custom: false,
      description: '360安全浏览器双核隔离接管：独立 UserDataDir + 环境目录隔离，支持多账号独立登录与链接路由。',
      verification_status: 'experimental',
      detect_exe_names: ['360se.exe'],
      default_install_paths: ['%APPDATA%\\360se6\\Application\\360se.exe'],
      user_data_dir_flag: '--user-data-dir',
      cdp_port_flag: '--remote-debugging-port',
      proxy_flag: '--proxy-server',
      ua_flag: '--user-agent',
      extra_args: ['--no-first-run'],
      isolate_env_dirs: true,
      recommend_local_proxy: true,
      recommend_tier2_hook: false,
      associated_schemes: ['se360', 'http', 'https'],
      default_mobile_ua: DEFAULT_MOBILE_CHROME_UA,
      notes: '开启 APPDATA/LOCALAPPDATA 重定向防止 360se 共享主账户与本地配置。',
    },
    {
      id: '360-chrome',
      name: '360极速浏览器 / 极速版X',
      kernel_kind: 'external_chromium',
      category: 'domestic',
      is_custom: false,
      description: '360极速浏览器（Chromium 内核）多开与隔离接管，支持 CDP、代理与扩展目录。',
      verification_status: 'experimental',
      detect_exe_names: ['360chrome.exe', '360ChromeX.exe'],
      default_install_paths: ['%LOCALAPPDATA%\\360ChromeX\\Chrome\\Application\\360ChromeX.exe'],
      user_data_dir_flag: '--user-data-dir',
      cdp_port_flag: '--remote-debugging-port',
      proxy_flag: '--proxy-server',
      ua_flag: '--user-agent',
      extra_args: ['--no-first-run'],
      isolate_env_dirs: true,
      recommend_local_proxy: false,
      recommend_tier2_hook: false,
      associated_schemes: ['360chrome', 'http', 'https'],
      default_mobile_ua: DEFAULT_MOBILE_CHROME_UA,
      notes: '极速版X 基于较新 Chromium 内核，兼容标准命令行参数与独立数据目录。',
    },
    {
      id: 'qq-browser',
      name: 'QQ浏览器 (QQBrowser)',
      kernel_kind: 'external_chromium',
      category: 'domestic',
      is_custom: false,
      description: '腾讯 QQ浏览器多开隔离接管：独立数据目录 + 环境重定向 + 可选微代理改写。',
      verification_status: 'experimental',
      detect_exe_names: ['QQBrowser.exe'],
      default_install_paths: ['C:\\Program Files (x86)\\Tencent\\QQBrowser\\QQBrowser.exe'],
      user_data_dir_flag: '--user-data-dir',
      cdp_port_flag: '--remote-debugging-port',
      proxy_flag: '--proxy-server',
      ua_flag: '--user-agent',
      extra_args: ['--no-first-run'],
      isolate_env_dirs: true,
      recommend_local_proxy: true,
      recommend_tier2_hook: false,
      associated_schemes: ['qqbrowser', 'http', 'https'],
      default_mobile_ua: DEFAULT_MOBILE_CHROME_UA,
      notes: '配合环境隔离可多开 QQ浏览器且互不串号；支持 qqbrowser:// 自定义协议路由。',
    },
    {
      id: 'sogou-explorer',
      name: '搜狗高速浏览器 (SogouExplorer)',
      kernel_kind: 'external_chromium',
      category: 'domestic',
      is_custom: false,
      description: '搜狗高速双核浏览器隔离接管，支持独立目录、环境隔离与本地微代理。',
      verification_status: 'experimental',
      detect_exe_names: ['SogouExplorer.exe'],
      default_install_paths: ['%LOCALAPPDATA%\\SogouExplorer\\SogouExplorer.exe'],
      user_data_dir_flag: '--user-data-dir',
      cdp_port_flag: '--remote-debugging-port',
      proxy_flag: '--proxy-server',
      ua_flag: '--user-agent',
      extra_args: ['--no-first-run'],
      isolate_env_dirs: true,
      recommend_local_proxy: true,
      recommend_tier2_hook: false,
      associated_schemes: ['sogoumse', 'http', 'https'],
      default_mobile_ua: DEFAULT_MOBILE_CHROME_UA,
      notes: '通过独立 APPDATA/LOCALAPPDATA 避免共享搜狗云账号配置。',
    },
    {
      id: 'uc-browser',
      name: 'UC浏览器桌面版 (UCBrowser)',
      kernel_kind: 'external_chromium',
      category: 'domestic',
      is_custom: false,
      description: 'UC浏览器桌面版独立隔离与手机 UA 伪装接管。',
      verification_status: 'experimental',
      detect_exe_names: ['UCBrowser.exe'],
      default_install_paths: ['C:\\Program Files (x86)\\UCBrowser\\Application\\UCBrowser.exe'],
      user_data_dir_flag: '--user-data-dir',
      cdp_port_flag: '--remote-debugging-port',
      proxy_flag: '--proxy-server',
      ua_flag: '--user-agent',
      extra_args: ['--no-first-run'],
      isolate_env_dirs: true,
      recommend_local_proxy: true,
      recommend_tier2_hook: false,
      associated_schemes: ['ucbrowser', 'http', 'https'],
      default_mobile_ua: DEFAULT_MOBILE_CHROME_UA,
      notes: '推荐启用本地微代理保证 UA 与请求头改写生效。',
    },
    {
      id: '2345-explorer',
      name: '2345加速浏览器 (2345Explorer)',
      kernel_kind: 'external_chromium',
      category: 'domestic',
      is_custom: false,
      description: '2345加速浏览器双核隔离多开与环境目录重定向。',
      verification_status: 'experimental',
      detect_exe_names: ['2345Explorer.exe'],
      default_install_paths: ['C:\\Program Files (x86)\\2345Soft\\2345Explorer\\2345Explorer.exe'],
      user_data_dir_flag: '--user-data-dir',
      cdp_port_flag: '--remote-debugging-port',
      proxy_flag: '--proxy-server',
      ua_flag: '--user-agent',
      extra_args: ['--no-first-run'],
      isolate_env_dirs: true,
      recommend_local_proxy: true,
      recommend_tier2_hook: false,
      associated_schemes: ['http', 'https'],
      default_mobile_ua: DEFAULT_MOBILE_CHROME_UA,
      notes: '通过隔离环境目录防止多实例写入默认配置文件。',
    },
    {
      id: 'liebao-browser',
      name: '猎豹安全浏览器 (Liebao)',
      kernel_kind: 'external_chromium',
      category: 'domestic',
      is_custom: false,
      description: '猎豹安全浏览器双核隔离接管与独立数据目录多开。',
      verification_status: 'experimental',
      detect_exe_names: ['liebao.exe'],
      default_install_paths: ['C:\\Program Files (x86)\\liebao\\liebao.exe'],
      user_data_dir_flag: '--user-data-dir',
      cdp_port_flag: '--remote-debugging-port',
      proxy_flag: '--proxy-server',
      ua_flag: '--user-agent',
      extra_args: ['--no-first-run'],
      isolate_env_dirs: true,
      recommend_local_proxy: true,
      recommend_tier2_hook: false,
      associated_schemes: ['http', 'https'],
      default_mobile_ua: DEFAULT_MOBILE_CHROME_UA,
      notes: '建议配合环境隔离与本地微代理使用。',
    },
  ];

  const avatars = [
    {
      id: 'avk-agent-01',
      name: 'AI Agent 视觉助手',
      dojo: '自动化道场',
      tags: ['preset:agent-headed', 'mcp', 'ai'],
      notes: '离屏无激活有头浏览器，供 Claude / Cursor 通过 MCP 驱动与截图，不抢用户键鼠。',
      preset: 'agent_headed',
      kernel: {
        kind: 'chromium',
        kernel_id: 'pw:chromium-1234',
        executable_path: null,
        recipe_id: 'portable-chromium',
        extra_args: ['--no-first-run', '--window-position=-2400,-2400', '--renderer-process-limit=3'],
        env_vars: {},
        startup_urls: ['https://example.org/'],
        mote_html_path: null,
      },
      home: {
        data_dir: 'C:\\Users\\User\\AppData\\Local\\Avalokite\\avatars\\avk-agent-01',
        taken_over_from: null,
        isolate_env_dirs: false,
        cache_dir: null,
        ephemeral: false,
        downloads_dir: 'C:\\Users\\User\\AppData\\Local\\Avalokite\\avatars\\avk-agent-01\\downloads',
      },
      network: {
        proxy_url: null,
        proxy_bypass: ['127.0.0.1', 'localhost'],
        use_local_proxy: true,
        seclusion_offline: false,
        block_webrtc_leak: true,
        host_overrides: { 'api.local.test': '127.0.0.1:8080' },
        blocked_hosts: ['*.doubleclick.net'],
        latency_ms: 0,
        blocked_resource_types: [],
        block_private_networks: false,
        blocked_cidrs: [],
        easylist_enabled: false,
        easylist_rules: [],
        host_rate_limit_ms: 0,
        host_rate_limit_burst: 0,
        rewrite_rules: [
          {
            id: 'rule-1',
            name: '调试请求标识头',
            enabled: true,
            url_pattern: '*example.org*',
            set_request_headers: { 'X-Avalokite-Avatar': 'avk-agent-01' },
            remove_request_headers: ['If-None-Match'],
            set_response_headers: { 'Cache-Control': 'no-store' },
            replace_status: null,
            replace_content_type: null,
            replace_body: null,
            body_find: null,
            body_replace: null,
            disable_cache: true,
          },
        ],
      },
      identity: {
        user_agent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36',
        sync_client_hints: true,
        platform: 'Win32',
        accept_language: 'zh-CN,zh;q=0.9,en;q=0.8',
        locale: 'zh-CN',
        timezone: 'Asia/Shanghai',
        viewport_width: 1280,
        viewport_height: 800,
        device_scale_factor: 1.0,
        is_mobile: false,
        hardware_concurrency: 8,
        device_memory_gb: 8,
        font_allowlist: ['Segoe UI', 'Microsoft YaHei UI', 'Consolas'],
        webgl_vendor: 'Google Inc. (NVIDIA)',
        webgl_renderer: 'ANGLE (NVIDIA, Direct3D11 vs_5_0 ps_5_0)',
        canvas_noise_seed: null,
        hide_webdriver: true,
        geolocation: null,
        extra_headers: {},
        screen_width: 1920,
        screen_height: 1080,
        color_depth: 24,
        audio_noise_seed: null,
        block_battery_api: true,
        client_rects_noise_seed: null,
        block_webrtc_js: true,
        sanitize_media_devices: true,
        deterministic_freeze: false,
        freeze_epoch_ms: null,
        freeze_seed: null,
        freeze_css_animations: false,
      },
      extensions: {
        extension_dirs: [],
        preload_scripts: [
          {
            id: 'ps-1',
            name: '调试横幅标记',
            enabled: false,
            code: 'window.__AVALOKITE_DEBUG__ = true;',
          },
        ],
        inpage_devtools: false,
      },
      window: {
        mode: 'offscreen_no_activate',
        width: 1280,
        height: 800,
        muted: true,
        gpu_accelerated: true,
        wasm_optimized: false,
        possession_tier: 'tier3_baseline',
        max_memory_mb: 1024,
        capture_protection: 'none',
      },
      access: {
        enable_cdp: true,
        cdp_port: 19222,
        allow_mcp: true,
        metadata: { role: 'agent' },
        cdp_gateway_enabled: true,
        idle_timeout_secs: 0,
      },
      created_at: now,
      updated_at: now,
    },
    {
      id: 'avk-mobile-01',
      name: '手机版小号 · Edge',
      dojo: '接管道场',
      tags: ['recipe:edge-installed', 'mobile-ua'],
      notes: '接管本机 Edge，独立数据目录多开 + 微代理改写为手机版 UA。',
      preset: 'custom',
      kernel: {
        kind: 'external_chromium',
        kernel_id: 'sys:edge',
        executable_path: 'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe',
        recipe_id: 'edge-installed',
        extra_args: ['--no-first-run'],
        env_vars: {},
        startup_urls: ['https://example.org/'],
        mote_html_path: null,
      },
      home: {
        data_dir: 'C:\\Users\\User\\AppData\\Local\\Avalokite\\avatars\\avk-mobile-01',
        taken_over_from: 'C:\\Users\\User\\AppData\\Local\\Microsoft\\Edge\\User Data',
        isolate_env_dirs: true,
        cache_dir: null,
        ephemeral: false,
        downloads_dir: null,
      },
      network: {
        proxy_url: null,
        proxy_bypass: ['127.0.0.1', 'localhost'],
        use_local_proxy: true,
        seclusion_offline: false,
        block_webrtc_leak: false,
        host_overrides: {},
        blocked_hosts: [],
        latency_ms: 0,
        rewrite_rules: [
          {
            id: 'rule-mobile-ua',
            name: '手机版 UA 覆盖',
            enabled: true,
            url_pattern: '*example.org*',
            set_request_headers: {
              'User-Agent': 'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36',
            },
            set_response_headers: {},
            replace_status: null,
            replace_content_type: null,
            replace_body: null,
          },
        ],
      },
      identity: {
        user_agent: 'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36',
        sync_client_hints: true,
        platform: 'Linux armv8l',
        accept_language: 'zh-CN,zh;q=0.9',
        locale: 'zh-CN',
        timezone: 'Asia/Shanghai',
        viewport_width: 412,
        viewport_height: 915,
        device_scale_factor: 2.625,
        is_mobile: true,
        hardware_concurrency: 8,
        device_memory_gb: 8,
        font_allowlist: [],
        webgl_vendor: null,
        webgl_renderer: null,
        canvas_noise_seed: null,
        hide_webdriver: false,
        client_rects_noise_seed: null,
        block_webrtc_js: false,
        sanitize_media_devices: false,
      },
      extensions: { extension_dirs: [], preload_scripts: [] },
      window: {
        mode: 'normal',
        width: 460,
        height: 880,
        muted: false,
        gpu_accelerated: true,
        wasm_optimized: false,
        possession_tier: 'tier3_baseline',
        max_memory_mb: null,
      },
      access: { enable_cdp: true, cdp_port: 0, allow_mcp: true, metadata: {} },
      created_at: now,
      updated_at: now,
    },
    {
      id: 'avk-bare-01',
      name: '极简纯净开发窗',
      dojo: '默认道场',
      tags: ['preset:bare', 'dev'],
      notes: '关闭后台遥测与同步的单内核极简 Chromium，适合独立调试与多账号登录。',
      preset: 'bare_chromium',
      kernel: {
        kind: 'chromium',
        kernel_id: 'pw:chromium-1234',
        executable_path: null,
        recipe_id: 'portable-chromium',
        extra_args: ['--no-first-run', '--disable-sync', '--disable-background-networking'],
        env_vars: {},
        startup_urls: ['https://github.com/'],
        mote_html_path: null,
      },
      home: {
        data_dir: 'C:\\Users\\User\\AppData\\Local\\Avalokite\\avatars\\avk-bare-01',
        taken_over_from: null,
        isolate_env_dirs: false,
        cache_dir: null,
        ephemeral: false,
        downloads_dir: null,
      },
      network: {
        proxy_url: 'http://127.0.0.1:10808',
        proxy_bypass: ['127.0.0.1', 'localhost'],
        use_local_proxy: false,
        seclusion_offline: false,
        block_webrtc_leak: false,
        host_overrides: {},
        blocked_hosts: [],
        latency_ms: 0,
        rewrite_rules: [],
      },
      identity: {
        user_agent: null,
        sync_client_hints: true,
        platform: null,
        accept_language: null,
        locale: 'en-US',
        timezone: 'UTC',
        viewport_width: null,
        viewport_height: null,
        device_scale_factor: null,
        is_mobile: false,
        hardware_concurrency: null,
        device_memory_gb: null,
        font_allowlist: [],
        webgl_vendor: null,
        webgl_renderer: null,
        canvas_noise_seed: null,
        hide_webdriver: false,
        client_rects_noise_seed: null,
        block_webrtc_js: false,
        sanitize_media_devices: false,
      },
      extensions: { extension_dirs: [], preload_scripts: [] },
      window: {
        mode: 'normal',
        width: 1280,
        height: 800,
        muted: false,
        gpu_accelerated: true,
        wasm_optimized: false,
        possession_tier: 'tier3_baseline',
        max_memory_mb: null,
      },
      access: { enable_cdp: true, cdp_port: 0, allow_mcp: true, metadata: {} },
      created_at: now,
      updated_at: now,
    },
    {
      id: 'avk-wasm-01',
      name: 'WebGPU / WASM 游戏沙盒',
      dojo: '性能道场',
      tags: ['preset:game-wasm', 'webgpu'],
      notes: '硬件 GPU 光栅化 + WebGPU + WASM SIMD + 禁用后台标签节流。',
      preset: 'game_wasm',
      kernel: {
        kind: 'chromium',
        kernel_id: 'pw:chromium-1234',
        executable_path: null,
        recipe_id: 'portable-chromium',
        extra_args: ['--ignore-gpu-blocklist', '--enable-gpu-rasterization', '--enable-unsafe-webgpu'],
        env_vars: {},
        startup_urls: [],
        mote_html_path: null,
      },
      home: {
        data_dir: 'C:\\Users\\User\\AppData\\Local\\Avalokite\\avatars\\avk-wasm-01',
        taken_over_from: null,
        isolate_env_dirs: false,
        cache_dir: null,
        ephemeral: false,
        downloads_dir: null,
      },
      network: {
        proxy_url: null,
        proxy_bypass: ['127.0.0.1', 'localhost'],
        use_local_proxy: false,
        seclusion_offline: false,
        block_webrtc_leak: false,
        host_overrides: {},
        blocked_hosts: [],
        latency_ms: 0,
        rewrite_rules: [],
      },
      identity: {
        user_agent: null,
        sync_client_hints: true,
        platform: null,
        accept_language: null,
        locale: 'zh-CN',
        timezone: 'Asia/Shanghai',
        viewport_width: 1440,
        viewport_height: 900,
        device_scale_factor: 1.0,
        is_mobile: false,
        hardware_concurrency: 16,
        device_memory_gb: 16,
        font_allowlist: [],
        webgl_vendor: null,
        webgl_renderer: null,
        canvas_noise_seed: null,
        hide_webdriver: false,
        client_rects_noise_seed: null,
        block_webrtc_js: false,
        sanitize_media_devices: false,
      },
      extensions: { extension_dirs: [], preload_scripts: [] },
      window: {
        mode: 'normal',
        width: 1440,
        height: 900,
        muted: false,
        gpu_accelerated: true,
        wasm_optimized: true,
        possession_tier: 'tier3_baseline',
        max_memory_mb: null,
      },
      access: { enable_cdp: true, cdp_port: 0, allow_mcp: true, metadata: {} },
      created_at: now,
      updated_at: now,
    },
  ];

  const states = new Map([
    [
      'avk-agent-01',
      {
        avatar_id: 'avk-agent-01',
        running: true,
        suspended: false,
        pid: 18420,
        cdp_port: 19222,
        cdp_ws_url: 'ws://127.0.0.1:19222/devtools/browser/preview-session',
        local_proxy_port: 19510,
        started_at: now,
        memory_mb: 164.2,
        process_count: 5,
        effective_tier: 'tier3_baseline',
      },
    ],
  ]);

  const tabsByAvatar = new Map([
    [
      'avk-agent-01',
      [
        {
          id: 'tab-1',
          type: 'page',
          title: 'Avalokite Preview Target - Example Domain',
          url: 'https://example.org/',
          webSocketDebuggerUrl: 'ws://127.0.0.1:19222/devtools/page/tab-1',
        },
        {
          id: 'tab-2',
          type: 'page',
          title: 'Playwright Documentation',
          url: 'https://playwright.dev/',
          webSocketDebuggerUrl: 'ws://127.0.0.1:19222/devtools/page/tab-2',
        },
      ],
    ],
  ]);

  const cookiesByAvatar = new Map([
    [
      'avk-agent-01',
      [
        { name: 'avk_session', value: 'preview_tok_88a1', domain: '.example.org', path: '/', httpOnly: true, secure: true },
        { name: 'theme_pref', value: 'yangliu-qing', domain: 'example.org', path: '/', httpOnly: false, secure: false },
      ],
    ],
  ]);

  const storageByAvatar = new Map([
    [
      'avk-agent-01',
      {
        origin: 'https://example.org',
        local_storage: { workspace: 'bodhi-preview', locale: 'zh-CN' },
        session_storage: { step: 'ready' },
      },
    ],
  ]);

  const trafficByAvatar = new Map([
    [
      'avk-agent-01',
      [
        { timestamp: now, method: 'GET', target: 'http://example.org/', status: '200 OK', matched_rule: '调试请求标识头' },
        { timestamp: now, method: 'CONNECT', target: 'playwright.dev:443', status: '200 TUNNEL', matched_rule: null },
      ],
    ],
  ]);

  const snapshots = [
    {
      id: 'snap-preview-02',
      avatar_id: 'avk-agent-01',
      name: '登录后态语义冻结 #2',
      created_at: now,
      snapshot_dir: 'C:\\Users\\User\\AppData\\Local\\Avalokite\\snapshots\\snap-preview-02',
      tab_count: 2,
      cookie_count: 3,
      storage_origins: 2,
      includes_profile_files: true,
      manifest_sha256: 'c4a21d089e33b70f149afbf4c8996fb92427ae41e4649b934ca495991b7852b1',
      notes: '登录态刷新后自动冻结的增量语义快照',
    },
    {
      id: 'snap-preview-01',
      avatar_id: 'avk-agent-01',
      name: '初始登录态语义冻结',
      created_at: now,
      snapshot_dir: 'C:\\Users\\User\\AppData\\Local\\Avalokite\\snapshots\\snap-preview-01',
      tab_count: 2,
      cookie_count: 2,
      storage_origins: 1,
      includes_profile_files: true,
      manifest_sha256: 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855',
      notes: 'CDP 采集的标签、Cookie 与 Storage 语义快照',
    },
  ];

  const snapshotDetails = new Map([
    [
      'snap-preview-01',
      {
        tabs: [
          { url: 'https://example.org/', title: 'Example Domain', scroll_x: 0, scroll_y: 0 },
          { url: 'https://old.example.org/docs', title: 'Legacy Docs', scroll_x: 0, scroll_y: 0 },
        ],
        cookies: [
          { name: 'avk_session', value: 'preview_tok_v1', domain: '.example.org', path: '/' },
          { name: 'legacy_flag', value: '1', domain: '.example.org', path: '/' },
        ],
        storage: [{ origin: 'https://example.org', local_storage: { step: 'init' }, session_storage: {} }],
      },
    ],
    [
      'snap-preview-02',
      {
        tabs: [
          { url: 'https://example.org/', title: 'Example Domain', scroll_x: 0, scroll_y: 120 },
          { url: 'https://playwright.dev/', title: 'Playwright Documentation', scroll_x: 0, scroll_y: 0 },
        ],
        cookies: [
          { name: 'avk_session', value: 'preview_tok_88a1', domain: '.example.org', path: '/' },
          { name: 'theme_pref', value: 'yangliu-qing', domain: 'example.org', path: '/' },
          { name: 'csrf_token', value: 'tok_992a', domain: '.playwright.dev', path: '/' },
        ],
        storage: [
          { origin: 'https://example.org', local_storage: { workspace: 'bodhi-preview' }, session_storage: {} },
          { origin: 'https://playwright.dev', local_storage: { docs_lang: 'js' }, session_storage: {} },
        ],
      },
    ],
  ]);

  const bookmarksByAvatar = new Map([
    [
      'avk-agent-01',
      [
        { id: '10', folder: 'bookmark_bar', name: 'Example Domain', url: 'https://example.org/', date_added: now },
        { id: '11', folder: 'bookmark_bar/Dev', name: 'Playwright Docs', url: 'https://playwright.dev/', date_added: now },
        { id: '12', folder: 'bookmark_bar/Dev', name: 'Rust Documentation', url: 'https://docs.rs/', date_added: now },
      ],
    ],
    [
      'avk-mobile-01',
      [
        { id: '20', folder: 'bookmark_bar', name: 'Example', url: 'https://example.org/', date_added: now },
      ],
    ],
  ]);

  const historyByAvatar = new Map([
    [
      'avk-agent-01',
      [
        { id: 1, url: 'https://playwright.dev/docs/intro', title: 'Installation | Playwright', visit_count: 14, last_visit_time: now, domain: 'playwright.dev' },
        { id: 2, url: 'https://example.org/', title: 'Example Domain', visit_count: 9, last_visit_time: now, domain: 'example.org' },
        { id: 3, url: 'https://docs.rs/tokio/latest/tokio/', title: 'tokio - Rust', visit_count: 6, last_visit_time: now, domain: 'docs.rs' },
        { id: 4, url: 'https://playwright.dev/docs/api/class-page', title: 'Page | Playwright', visit_count: 4, last_visit_time: now, domain: 'playwright.dev' },
      ],
    ],
    [
      'avk-mobile-01',
      [
        { id: 10, url: 'https://example.org/list', title: 'Example', visit_count: 18, last_visit_time: now, domain: 'example.org' },
      ],
    ],
  ]);

  const extensionsByAvatar = new Map([
    [
      'avk-agent-01',
      [
        {
          dir: 'C:\\Users\\User\\AppData\\Local\\Avalokite\\avatars\\avk-agent-01\\Default\\Extensions\\avkhelper01\\1.2.0_0',
          name: 'Avalokite Dev Inspector',
          version: '1.2.0',
          description: 'Lightweight page telemetry and DOM marker helper for managed avatars.',
          manifest_version: 3,
          permissions: ['storage', 'tabs', 'activeTab'],
          valid: true,
          error: null,
        },
        {
          dir: 'C:\\Users\\User\\AppData\\Local\\Avalokite\\avatars\\avk-agent-01\\Default\\Extensions\\jsonfmt02\\0.9.4_0',
          name: 'JSON Tree Viewer',
          version: '0.9.4',
          description: 'Formats raw JSON responses cleanly in browser tabs.',
          manifest_version: 2,
          permissions: ['activeTab'],
          valid: true,
          error: null,
        },
      ],
    ],
  ]);

  const componentTemplates = [
    {
      id: 'tpl:id:win11-chrome',
      kind: 'identity',
      name: 'Windows 11 Desktop Chrome',
      description: '标准 Windows 11 桌面端 Chrome 131 身份积木，同步 Client Hints、常见系统字体与 1080p 屏幕参数。',
      builtin: true,
      payload: {
        user_agent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36',
        sync_client_hints: true,
        platform: 'Win32',
        accept_language: 'zh-CN,zh;q=0.9,en;q=0.8',
        locale: 'zh-CN',
        timezone: 'Asia/Shanghai',
        viewport_width: 1920,
        viewport_height: 1080,
        screen_width: 1920,
        screen_height: 1080,
        color_depth: 24,
        device_scale_factor: 1.0,
        is_mobile: false,
        hardware_concurrency: 8,
        device_memory_gb: 8.0,
        font_allowlist: ['Segoe UI', 'Microsoft YaHei', 'Arial', 'Consolas'],
        webgl_vendor: 'Google Inc. (NVIDIA)',
        webgl_renderer: 'ANGLE (NVIDIA, Direct3D11 vs_5_0 ps_5_0)',
        canvas_noise_seed: null,
        audio_noise_seed: null,
        hide_webdriver: false,
        block_battery_api: false,
        geolocation: null,
        extra_headers: {},
      },
    },
    {
      id: 'tpl:id:macos-chrome',
      kind: 'identity',
      name: 'macOS Apple Silicon Chrome',
      description: 'macOS Retina (2x DPR) Chrome 131 桌面身份积木，适配跨平台前端调试与美西时区测试。',
      builtin: true,
      payload: {
        user_agent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36',
        sync_client_hints: true,
        platform: 'MacIntel',
        accept_language: 'en-US,en;q=0.9',
        locale: 'en-US',
        timezone: 'America/Los_Angeles',
        viewport_width: 1440,
        viewport_height: 900,
        screen_width: 1440,
        screen_height: 900,
        color_depth: 30,
        device_scale_factor: 2.0,
        is_mobile: false,
        hardware_concurrency: 8,
        device_memory_gb: 8.0,
        font_allowlist: ['Helvetica Neue', 'SF Pro Text', 'Arial', 'Menlo'],
        webgl_vendor: 'Google Inc. (Apple)',
        webgl_renderer: 'ANGLE (Apple, Apple M2, OpenGL 4.1)',
        canvas_noise_seed: null,
        audio_noise_seed: null,
        hide_webdriver: false,
        block_battery_api: false,
        geolocation: null,
        extra_headers: {},
      },
    },
    {
      id: 'tpl:id:android-chrome-mobile',
      kind: 'identity',
      name: 'Android Chrome 手机端 (Pixel 8)',
      description: 'Android 14 Chrome 131 移动端身份积木（412x915 @2.625 + 移动端 Client Hints），适合移动端 H5 视图。',
      builtin: true,
      payload: {
        user_agent: 'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36',
        sync_client_hints: true,
        platform: 'Linux armv8l',
        accept_language: 'zh-CN,zh;q=0.9',
        locale: 'zh-CN',
        timezone: 'Asia/Shanghai',
        viewport_width: 412,
        viewport_height: 915,
        screen_width: 412,
        screen_height: 915,
        color_depth: 24,
        device_scale_factor: 2.625,
        is_mobile: true,
        hardware_concurrency: 8,
        device_memory_gb: 8.0,
        font_allowlist: [],
        webgl_vendor: null,
        webgl_renderer: null,
        canvas_noise_seed: null,
        audio_noise_seed: null,
        hide_webdriver: false,
        block_battery_api: false,
        geolocation: null,
        extra_headers: {},
      },
    },
    {
      id: 'tpl:id:ios-safari-mobile',
      kind: 'identity',
      name: 'iOS 17 Safari Mobile',
      description: 'iPhone iOS 17.5 Safari 移动端视口与身份积木，适合移动端兼容验证。',
      builtin: true,
      payload: {
        user_agent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1',
        sync_client_hints: true,
        platform: 'iPhone',
        accept_language: 'zh-CN,zh-Hans;q=0.9',
        locale: 'zh-CN',
        timezone: 'Asia/Shanghai',
        viewport_width: 390,
        viewport_height: 844,
        screen_width: 390,
        screen_height: 844,
        color_depth: 24,
        device_scale_factor: 3.0,
        is_mobile: true,
        hardware_concurrency: 6,
        device_memory_gb: null,
        font_allowlist: [],
        webgl_vendor: null,
        webgl_renderer: null,
        canvas_noise_seed: null,
        audio_noise_seed: null,
        hide_webdriver: false,
        block_battery_api: false,
        geolocation: null,
        extra_headers: {},
      },
    },
    {
      id: 'tpl:id:privacy-minimal',
      kind: 'identity',
      name: '极简隐私表面 (Privacy Minimal)',
      description: '最小化硬件与字体暴露面：统一 4C/4G 屏幕参数、字体白名单、确定性 Canvas/Audio 微扰与禁用 Battery API。',
      builtin: true,
      payload: {
        user_agent: null,
        sync_client_hints: true,
        platform: null,
        accept_language: null,
        locale: null,
        timezone: null,
        viewport_width: null,
        viewport_height: null,
        screen_width: 1280,
        screen_height: 800,
        color_depth: 24,
        device_scale_factor: null,
        is_mobile: false,
        hardware_concurrency: 4,
        device_memory_gb: 4.0,
        font_allowlist: ['Arial', 'Times New Roman', 'Courier New'],
        webgl_vendor: null,
        webgl_renderer: null,
        canvas_noise_seed: 42,
        audio_noise_seed: 42,
        hide_webdriver: true,
        block_battery_api: true,
        geolocation: null,
        extra_headers: {},
      },
    },
    {
      id: 'tpl:script:block-visibility-blur',
      kind: 'script',
      name: '阻止后台失焦检测 (Visibility & Blur Shield)',
      description: '固定 document.visibilityState="visible" 并拦截 visibilitychange/blur 事件，防止后台运行或离屏渲染时网页暂停播放/脚本降频。',
      builtin: true,
      payload: {
        id: 'tpl:script:block-visibility-blur',
        name: '阻止后台失焦/切页暂停检测',
        enabled: true,
        code: "Object.defineProperty(Document.prototype, 'visibilityState', { get: () => 'visible', configurable: true });",
      },
    },
    {
      id: 'tpl:script:allow-copy-paste',
      kind: 'script',
      name: '恢复右键与复制粘贴 (Allow Copy & Paste)',
      description: '解除网页对右键菜单、文本选择及 copy/cut/paste 事件的阻断。',
      builtin: true,
      payload: {
        id: 'tpl:script:allow-copy-paste',
        name: '恢复右键菜单与自由复制粘贴',
        enabled: true,
        code: "['copy','cut','paste','contextmenu','selectstart'].forEach(e=>window.addEventListener(e,ev=>ev.stopImmediatePropagation(),true));",
      },
    },
    {
      id: 'tpl:script:console-hook',
      kind: 'script',
      name: 'Fetch / XHR 控制台日志钩子',
      description: '在 DevTools 控制台记录所有页面发起的 fetch 与 XHR 请求方法及 URL，便于极客抓包分析。',
      builtin: true,
      payload: {
        id: 'tpl:script:console-hook',
        name: '控制台网络请求监听 (Fetch/XHR Hook)',
        enabled: true,
        code: "const f=window.fetch;window.fetch=function(u,i){console.info('[AVK-FETCH]',u);return f.apply(this,arguments);};",
      },
    },
    {
      id: 'tpl:rewrite:mobile-ua-android',
      kind: 'rewrite',
      name: 'Android Chrome 手机版 UA 改写规则',
      description: '在微代理/CDP 请求层覆盖 User-Agent 为 Android Chrome 手机版。',
      builtin: true,
      payload: {
        id: 'tpl:rewrite:mobile-ua-android',
        name: 'Android Chrome 手机版 UA 请求头改写',
        enabled: true,
        url_pattern: '*',
        set_request_headers: {
          'User-Agent': 'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36',
        },
        remove_request_headers: [],
        set_response_headers: {},
        replace_status: null,
        replace_content_type: null,
        replace_body: null,
        body_find: null,
        body_replace: null,
        disable_cache: false,
      },
    },
    {
      id: 'tpl:rewrite:disable-cache',
      kind: 'rewrite',
      name: '强制禁用缓存 (Disable HTTP Cache)',
      description: '剔除请求 If-None-Match 与响应 ETag 并注入 Cache-Control: no-store，保证每次加载最新页面。',
      builtin: true,
      payload: {
        id: 'tpl:rewrite:disable-cache',
        name: '强制禁用 HTTP 缓存',
        enabled: true,
        url_pattern: '*',
        set_request_headers: {},
        remove_request_headers: ['If-None-Match', 'If-Modified-Since'],
        set_response_headers: { 'Cache-Control': 'no-store, no-cache, must-revalidate' },
        replace_status: null,
        replace_content_type: null,
        replace_body: null,
        body_find: null,
        body_replace: null,
        disable_cache: true,
      },
    },
    {
      id: 'tpl:rewrite:inject-banner',
      kind: 'rewrite',
      name: '页面调试角标注入 (Inject Banner)',
      description: '通过局部响应体替换在 </body> 前注入无干扰的受管环境角标，快速区分多开化身窗口。',
      builtin: true,
      payload: {
        id: 'tpl:rewrite:inject-banner',
        name: '页面右下角注入受管调试角标',
        enabled: true,
        url_pattern: '*',
        set_request_headers: {},
        remove_request_headers: [],
        set_response_headers: {},
        replace_status: null,
        replace_content_type: null,
        replace_body: null,
        body_find: '</body>',
        body_replace: '<div data-avk-banner="1" style="position:fixed;right:10px;bottom:10px;z-index:2147483647;background:#1e293b;color:#f8fafc;padding:4px 10px;border-radius:6px;font:12px sans-serif;">Avalokite Managed</div></body>',
        disable_cache: false,
      },
    },
  ];

  const discoveredProfiles = [
    {
      id: 'profile:chrome',
      browser_name: 'Google Chrome',
      kernel_kind: 'external_chromium',
      profile_dir: 'C:\\Users\\User\\AppData\\Local\\Google\\Chrome\\User Data',
      inspection: {
        source_dir: 'C:\\Users\\User\\AppData\\Local\\Google\\Chrome\\User Data',
        detected_kind: 'external_chromium',
        has_cookies_db: true,
        has_bookmarks: true,
        bookmark_count: 68,
        has_preferences: true,
        has_local_state: true,
        has_abe_key: true,
        extension_ids: ['cjpalhdlnbpafiamejdnhcphjbkeiagm', 'fmkadmapgofadopljbjfkapdkoienihi'],
        cache_bytes: 184 * 1024 * 1024,
        total_bytes: 412 * 1024 * 1024,
      },
    },
    {
      id: 'profile:edge',
      browser_name: 'Microsoft Edge',
      kernel_kind: 'external_chromium',
      profile_dir: 'C:\\Users\\User\\AppData\\Local\\Microsoft\\Edge\\User Data',
      inspection: {
        source_dir: 'C:\\Users\\User\\AppData\\Local\\Microsoft\\Edge\\User Data',
        detected_kind: 'external_chromium',
        has_cookies_db: true,
        has_bookmarks: true,
        bookmark_count: 29,
        has_preferences: true,
        has_local_state: true,
        has_abe_key: true,
        extension_ids: ['gighmmpiobklfepjocnamgkkbiglidom'],
        cache_bytes: 96 * 1024 * 1024,
        total_bytes: 230 * 1024 * 1024,
      },
    },
    {
      id: 'profile:360se',
      browser_name: '360安全浏览器 (360SE)',
      kernel_kind: 'external_chromium',
      profile_dir: 'C:\\Users\\User\\AppData\\Roaming\\360se6\\User Data',
      inspection: {
        source_dir: 'C:\\Users\\User\\AppData\\Roaming\\360se6\\User Data',
        detected_kind: 'external_chromium',
        has_cookies_db: true,
        has_bookmarks: true,
        bookmark_count: 24,
        has_preferences: true,
        has_local_state: true,
        has_abe_key: false,
        extension_ids: ['ext360adblock0000000000000000001'],
        cache_bytes: 72 * 1024 * 1024,
        total_bytes: 175 * 1024 * 1024,
      },
    },
    {
      id: 'profile:qqbrowser',
      browser_name: 'QQ浏览器 (QQBrowser)',
      kernel_kind: 'external_chromium',
      profile_dir: 'C:\\Users\\User\\AppData\\Local\\Tencent\\QQBrowser\\User Data',
      inspection: {
        source_dir: 'C:\\Users\\User\\AppData\\Local\\Tencent\\QQBrowser\\User Data',
        detected_kind: 'external_chromium',
        has_cookies_db: true,
        has_bookmarks: true,
        bookmark_count: 19,
        has_preferences: true,
        has_local_state: true,
        has_abe_key: false,
        extension_ids: [],
        cache_bytes: 58 * 1024 * 1024,
        total_bytes: 136 * 1024 * 1024,
      },
    },
    {
      id: 'profile:firefox:0:default-release',
      browser_name: 'Mozilla Firefox (default-release)',
      kernel_kind: 'gecko',
      profile_dir: 'C:\\Users\\User\\AppData\\Roaming\\Mozilla\\Firefox\\Profiles\\default-release',
      inspection: {
        source_dir: 'C:\\Users\\User\\AppData\\Roaming\\Mozilla\\Firefox\\Profiles\\default-release',
        detected_kind: 'gecko',
        has_cookies_db: true,
        has_bookmarks: false,
        bookmark_count: 0,
        has_preferences: true,
        has_local_state: false,
        has_abe_key: false,
        extension_ids: [],
        cache_bytes: 42 * 1024 * 1024,
        total_bytes: 118 * 1024 * 1024,
      },
    },
  ];

  const installTasks = new Map();
  const pendingRoutes = [];

  const routes = [
    {
      id: 'route-demo-chooser',
      name: '示例分享链接 -> 弹窗临选浏览器化身',
      enabled: true,
      priority: 10,
      scheme: 'https',
      host_pattern: '*example.org*',
      path_pattern: '/share/*',
      action: 'ask',
      target_avatar_id: null,
      auto_launch: true,
    },
  ];

  const hkcuSchemes = new Map([
    ['avk', { scheme: 'avk', registered: false, command: null }],
    ['qqbrowser', { scheme: 'qqbrowser', registered: false, command: null }],
    ['se360', { scheme: 'se360', registered: false, command: null }],
  ]);

  const schedules = [
    {
      id: 'sched-01',
      avatar_id: 'avk-agent-01',
      name: '每小时自动冻结语义快照',
      action: 'snapshot',
      interval_minutes: 60,
      enabled: true,
      last_run_at: now,
    },
  ];

  let journalSeq = 4;
  const journal = [
    { id: 3, timestamp: now, event: 'launch', avatar_id: 'avk-agent-01', summary: '启动化身「AI Agent 视觉助手」(PID 18420)', detail: 'cdp=19222 local_proxy=19510' },
    { id: 2, timestamp: now, event: 'snapshot_freeze', avatar_id: 'avk-agent-01', summary: '冻结快照「初始登录态语义冻结」(tabs=2, cookies=2)', detail: 'snap-preview-01' },
    { id: 1, timestamp: now, event: 'takeover', avatar_id: 'avk-mobile-01', summary: '接管外部浏览器「手机版小号 · Edge」', detail: 'recipe=edge-installed mobile=true' },
  ];

  const agentCanvasState = new Map([
    ['avk-agent-01', { lastClick: null, typedText: '', lastKey: '', htmlTitle: 'Example Domain (Preview Live Frame)', scrollX: 0, scrollY: 0, media: 'screen', colorScheme: 'dark', reducedMotion: '' }],
  ]);

  const prefsByAvatar = new Map([
    [
      'avk-agent-01',
      {
        exists: true,
        prefs_path: 'C:\\Users\\User\\AppData\\Local\\Avalokite\\avatars\\avk-agent-01\\Default\\Preferences',
        homepage: 'https://example.org/',
        download_dir: 'C:\\Users\\User\\AppData\\Local\\Avalokite\\avatars\\avk-agent-01\\downloads',
        spellcheck_enabled: false,
        do_not_track: true,
        accept_languages: 'zh-CN,zh,en-US,en',
        autofill_enabled: false,
        password_manager_enabled: false,
        translate_enabled: false,
        custom_paths: { 'browser.show_home_button': true },
      },
    ],
  ]);

  const cacheStorageByAvatar = new Map([
    [
      'avk-agent-01',
      [
        {
          cache_id: 'https://example.org|avk-static-v1',
          cache_name: 'avk-static-v1',
          security_origin: 'https://example.org',
          entry_count: 2,
          entries: [
            {
              url: 'https://example.org/app.js',
              method: 'GET',
              status: 200,
              status_text: 'OK',
              response_type: 'basic',
              content_type: 'application/javascript; charset=utf-8',
              response_time: Date.now() / 1000,
            },
            {
              url: 'https://example.org/api/config.json',
              method: 'GET',
              status: 200,
              status_text: 'OK',
              response_type: 'basic',
              content_type: 'application/json; charset=utf-8',
              response_time: Date.now() / 1000,
            },
          ],
        },
      ],
    ],
  ]);

  const indexedDbByAvatar = new Map([
    [
      'avk-agent-01',
      [
        {
          name: 'avk_session_db',
          version: 3,
          security_origin: 'https://example.org',
          object_stores: [
            { name: 'tokens', key_path: 'id', auto_increment: false, indexes: ['by_origin', 'by_expiry'] },
            { name: 'events', key_path: 'seq', auto_increment: true, indexes: ['by_ts'] },
          ],
        },
        {
          name: 'app_cache_v2',
          version: 1,
          security_origin: 'https://example.org',
          object_stores: [
            { name: 'blobs', key_path: 'key', auto_increment: false, indexes: [] },
          ],
        },
      ],
    ],
  ]);

  const scripts = [
    {
      id: 'scr-demo-audit',
      name: '示例：只读页面巡检与截图',
      description: '零 Token 确定性回放示例（全步骤只读安全，支持 Dry-Run 与 JS/Python 导出）',
      avatar_id: 'avk-agent-01',
      read_only_safe: true,
      created_at: now,
      updated_at: now,
      steps: [
        { command: 'tab.navigate', params: { avatar_id: 'avk-agent-01', url: 'https://example.org/' }, note: 'Open target', recorded_at: now },
        { command: 'page.wait_for', params: { avatar_id: 'avk-agent-01', wait_until: 'settled', timeout_ms: 5000 }, note: 'Wait settled', recorded_at: now },
        { command: 'page.markdown', params: { avatar_id: 'avk-agent-01', strip_mode: 'clutter' }, note: 'Extract Markdown', recorded_at: now },
      ],
    },
  ];

  const recordingState = {
    active: false,
    avatar_id: null,
    name: '',
    description: '',
    started_at: null,
    steps: [],
  };

  const inpageDevtoolsByAvatar = new Map([['avk-agent-01', false]]);
  const virtualClockByAvatar = new Map([
    ['avk-agent-01', { epochMs: 1700000000000, perfNow: 0, seed: 42 }],
  ]);
  const previewEnvKeys = ['AVK_DEMO_API_KEY', 'AVK_TEST_USER'];
  const fastSessions = new Map();
  const easylistBuiltinByAvatar = new Map([['avk-agent-01', true]]);

  function addJournal(event, avatarId, summary, detail = '') {
    journal.unshift({
      id: journalSeq++,
      timestamp: nowIso(),
      event,
      avatar_id: avatarId || null,
      summary,
      detail,
    });
  }

  return {
    presets,
    matrix,
    kernels,
    recipes,
    avatars,
    states,
    tabsByAvatar,
    cookiesByAvatar,
    storageByAvatar,
    trafficByAvatar,
    snapshots,
    snapshotDetails,
    bookmarksByAvatar,
    historyByAvatar,
    extensionsByAvatar,
    componentTemplates,
    discoveredProfiles,
    installTasks,
    pendingRoutes,
    routes,
    hkcuSchemes,
    schedules,
    journal,
    agentCanvasState,
    prefsByAvatar,
    cacheStorageByAvatar,
    indexedDbByAvatar,
    scripts,
    recordingState,
    inpageDevtoolsByAvatar,
    virtualClockByAvatar,
    previewEnvKeys,
    fastSessions,
    easylistBuiltinByAvatar,
    addJournal,
  };
}

let previewStore = null;
function getPreviewStore() {
  if (!previewStore) previewStore = createPreviewStore();
  return previewStore;
}

function wildcardMatch(pattern, text) {
  const re = new RegExp(
    '^' +
      String(pattern || '*')
        .replace(/[.+^${}()|[\]\\]/g, '\\$&')
        .replace(/\*/g, '.*')
        .replace(/\?/g, '.') +
      '$',
    'i'
  );
  return re.test(String(text || ''));
}

function renderPreviewScreenshotBase64(avatar, state, canvasInfo) {
  const w = 960;
  const h = 540;
  const clickBadge = canvasInfo.lastClick
    ? `<circle cx="${Math.round(canvasInfo.lastClick.x)}" cy="${Math.round(canvasInfo.lastClick.y)}" r="14" fill="none" stroke="#5A7052" stroke-width="3"/><circle cx="${Math.round(canvasInfo.lastClick.x)}" cy="${Math.round(canvasInfo.lastClick.y)}" r="4" fill="#5A7052"/>`
    : '';
  const safeName = String(avatar.name || '').replace(/[<>&"]/g, '');
  const safeTitle = String(canvasInfo.htmlTitle || 'Live CDP Frame').replace(/[<>&"]/g, '');
  const safeTyped = String(canvasInfo.typedText || '(none)').replace(/[<>&"]/g, '');
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="0 0 ${w} ${h}">
    <rect width="${w}" height="${h}" fill="#181c17"/>
    <rect x="24" y="20" width="912" height="44" rx="10" fill="#232821"/>
    <circle cx="48" cy="42" r="6" fill="#7ad39a"/>
    <text x="68" y="47" fill="#e5ebe3" font-family="Segoe UI, sans-serif" font-size="15">CDP Live Frame · ${safeName} · PID ${state.pid} · Port ${state.cdp_port}</text>
    <rect x="24" y="80" width="912" height="436" rx="14" fill="#111511" stroke="#394437" stroke-width="1.5"/>
    <text x="56" y="140" fill="#c3d4bc" font-family="Segoe UI, sans-serif" font-size="24" font-weight="600">${safeTitle}</text>
    <text x="56" y="182" fill="#9ea89b" font-family="Segoe UI, sans-serif" font-size="15">Non-Stealing Offscreen Headed Render · Local Preview Frame</text>
    <rect x="56" y="216" width="848" height="72" rx="10" fill="#1e241c" stroke="#455540"/>
    <text x="76" y="246" fill="#9ea89b" font-family="Consolas, monospace" font-size="13">Last CDP Input Text: ${safeTyped}</text>
    <text x="76" y="272" fill="#9ea89b" font-family="Consolas, monospace" font-size="13">Last Key: ${String(canvasInfo.lastKey || '(none)').replace(/[<>&"]/g, '')}   Last Click: ${canvasInfo.lastClick ? `${Math.round(canvasInfo.lastClick.x)}, ${Math.round(canvasInfo.lastClick.y)}` : '(click image to test)'}</text>
    ${clickBadge}
  </svg>`;
  // Encode UTF-8 SVG cleanly as base64.
  const bytes = new TextEncoder().encode(svg);
  let bin = '';
  for (const b of bytes) bin += String.fromCharCode(b);
  return { format: 'svg+xml', base64: btoa(bin) };
}

async function executePreview(cmd, p = {}) {
  const s = getPreviewStore();

  switch (cmd) {
    case 'ping':
      return {
        app: 'Avalokite',
        name_zh: '观世音',
        version: '0.0.2',
        data_root: 'C:\\Users\\User\\AppData\\Local\\Avalokite (Preview)',
        kernels_dir: 'C:\\Avalokite\\kernels',
        hook_dll_available: false,
      };

    case 'avatar.list':
      return {
        avatars: s.avatars.map((a) => structuredClone(a)),
        states: [...s.states.values()].map((st) => structuredClone(st)),
      };

    case 'avatar.get': {
      const a = s.avatars.find((x) => x.id === p.id);
      if (!a) throw new Error(`Avatar not found: ${p.id}`);
      return structuredClone(a);
    }

    case 'avatar.upsert': {
      const incoming = structuredClone(p.profile || p);
      if (!incoming.id) incoming.id = uid('avk');
      if (!incoming.home) incoming.home = {};
      if (!incoming.home.data_dir) {
        incoming.home.data_dir = `C:\\Users\\User\\AppData\\Local\\Avalokite\\avatars\\${incoming.id}`;
      }
      incoming.updated_at = nowIso();
      if (!incoming.created_at) incoming.created_at = incoming.updated_at;
      const idx = s.avatars.findIndex((x) => x.id === incoming.id);
      if (idx >= 0) s.avatars[idx] = incoming;
      else s.avatars.unshift(incoming);
      s.addJournal('upsert', incoming.id, `保存化身「${incoming.name}」`);
      return structuredClone(incoming);
    }

    case 'avatar.delete': {
      s.states.delete(p.id);
      const idx = s.avatars.findIndex((x) => x.id === p.id);
      const removed = idx >= 0 ? s.avatars.splice(idx, 1)[0] : null;
      s.addJournal('delete', p.id, `回收站移除化身「${removed ? removed.name : p.id}」`);
      return { deleted: p.id };
    }

    case 'avatar.clone': {
      const src = s.avatars.find((x) => x.id === p.id);
      if (!src) throw new Error(`Avatar not found: ${p.id}`);
      const copy = structuredClone(src);
      copy.id = uid('avk');
      copy.name = p.name || `${src.name} - 副本`;
      copy.home.data_dir = `C:\\Users\\User\\AppData\\Local\\Avalokite\\avatars\\${copy.id}`;
      copy.access.cdp_port = 0;
      copy.created_at = nowIso();
      copy.updated_at = copy.created_at;
      s.avatars.unshift(copy);
      s.addJournal('clone', copy.id, `克隆化身「${copy.name}」<- 「${src.name}」`);
      return structuredClone(copy);
    }

    case 'avatar.batch_create': {
      const count = Math.max(1, Math.min(100, Number(p.count) || 2));
      const created = [];
      for (let i = 1; i <= count; i++) {
        const name = `${p.prefix || 'Avatar'}-${String(i).padStart(2, '0')}`;
        const av = await executePreview('preset.create', { name, preset: p.preset || 'bare_chromium' });
        if (p.dojo) {
          const ref = s.avatars.find((x) => x.id === av.id);
          if (ref) ref.dojo = p.dojo;
          av.dojo = p.dojo;
        }
        created.push(av);
      }
      return created;
    }

    case 'avatar.swap_components': {
      const dst = s.avatars.find((x) => x.id === p.target_id);
      const src = s.avatars.find((x) => x.id === p.source_id);
      if (!dst || !src) throw new Error('Source or target avatar not found');
      const comps = Array.isArray(p.components) ? p.components : [];
      for (const c of comps) {
        if (c === 'kernel') dst.kernel = structuredClone(src.kernel);
        if (c === 'network') dst.network = structuredClone(src.network);
        if (c === 'identity') dst.identity = structuredClone(src.identity);
        if (c === 'extensions') dst.extensions = structuredClone(src.extensions);
        if (c === 'window') dst.window = structuredClone(src.window);
        if (c === 'access') dst.access = structuredClone(src.access);
      }
      dst.updated_at = nowIso();
      s.addJournal('component_swap', dst.id, `组件置换：从「${src.name}」移入 ${comps.join(', ')}`);
      return structuredClone(dst);
    }

    case 'avatar.launch': {
      const av = s.avatars.find((x) => x.id === p.id);
      if (!av) throw new Error(`Avatar not found: ${p.id}`);
      const cdpPort = av.access?.enable_cdp ? (av.access.cdp_port || (19200 + Math.floor(Math.random() * 500))) : null;
      const proxyPort = av.network?.use_local_proxy ? (19600 + Math.floor(Math.random() * 300)) : null;
      const st = {
        avatar_id: av.id,
        running: true,
        suspended: false,
        pid: 12000 + Math.floor(Math.random() * 20000),
        cdp_port: cdpPort,
        cdp_ws_url: cdpPort ? `ws://127.0.0.1:${cdpPort}/devtools/browser/preview` : null,
        local_proxy_port: proxyPort,
        started_at: nowIso(),
        memory_mb: Number((110 + Math.random() * 90).toFixed(1)),
        process_count: 4,
        effective_tier: av.window?.possession_tier || 'tier3_baseline',
      };
      s.states.set(av.id, st);
      if (!s.tabsByAvatar.has(av.id)) {
        const startUrl = (av.kernel?.startup_urls && av.kernel.startup_urls[0]) || 'https://example.org/';
        s.tabsByAvatar.set(av.id, [{ id: uid('tab'), type: 'page', title: av.name, url: startUrl }]);
      }
      if (!s.cookiesByAvatar.has(av.id)) s.cookiesByAvatar.set(av.id, []);
      if (!s.storageByAvatar.has(av.id)) {
        s.storageByAvatar.set(av.id, { origin: 'https://example.org', local_storage: {}, session_storage: {} });
      }
      if (!s.trafficByAvatar.has(av.id)) s.trafficByAvatar.set(av.id, []);
      s.agentCanvasState.set(av.id, { lastClick: null, typedText: '', lastKey: '', htmlTitle: `${av.name} (Preview Live Frame)` });
      s.addJournal('launch', av.id, `启动化身「${av.name}」(PID ${st.pid})`);
      return structuredClone(st);
    }

    case 'avatar.stop': {
      const av = s.avatars.find((x) => x.id === p.id);
      const st = s.states.get(p.id);
      s.states.delete(p.id);
      const ephemeral_recycled = Boolean(av?.home?.ephemeral);
      if (st) {
        s.addJournal(
          'stop',
          p.id,
          `停止化身 (PID ${st.pid})${ephemeral_recycled ? ' · 阅后即焚已回收居所' : ''}`
        );
      }
      return { stopped: p.id, ephemeral_recycled };
    }

    case 'avatar.stop_all': {
      const count = s.states.size;
      s.states.clear();
      s.addJournal('stop_all', null, `全部停止 ${count} 具运行中化身`);
      return { stopped_count: count };
    }

    case 'runtime.states':
      return [...s.states.values()].map((st) => structuredClone(st));

    case 'preset.list':
      return structuredClone(s.presets);

    case 'preset.create': {
      const kind = p.preset || 'bare_chromium';
      const id = uid('avk');
      const now = nowIso();
      const base = {
        id,
        name: p.name || `Preset-${kind}`,
        dojo: kind === 'agent_headed' || kind === 'headless' ? '自动化道场' : kind === 'game_wasm' ? '性能道场' : '默认道场',
        tags: [`preset:${kind.replace('_', '-')}`],
        notes: (s.presets.find((x) => x.kind === kind) || {}).summary_zh || '',
        preset: kind,
        kernel: { kind: 'chromium', kernel_id: 'pw:chromium-1234', executable_path: null, recipe_id: 'portable-chromium', extra_args: [], env_vars: {}, startup_urls: [], mote_html_path: null },
        home: { data_dir: `C:\\Users\\User\\AppData\\Local\\Avalokite\\avatars\\${id}`, taken_over_from: null, isolate_env_dirs: false, cache_dir: null, ephemeral: false, downloads_dir: null },
        network: { proxy_url: null, proxy_bypass: ['127.0.0.1', 'localhost'], use_local_proxy: false, seclusion_offline: false, block_webrtc_leak: false, host_overrides: {}, blocked_hosts: [], latency_ms: 0, blocked_resource_types: [], block_private_networks: false, blocked_cidrs: [], rewrite_rules: [] },
        identity: { user_agent: null, sync_client_hints: true, platform: null, accept_language: null, locale: null, timezone: null, viewport_width: null, viewport_height: null, device_scale_factor: null, is_mobile: false, hardware_concurrency: null, device_memory_gb: null, font_allowlist: [], webgl_vendor: null, webgl_renderer: null, canvas_noise_seed: null, hide_webdriver: false, client_rects_noise_seed: null, block_webrtc_js: false, sanitize_media_devices: false, deterministic_freeze: false, freeze_epoch_ms: null, freeze_seed: null, freeze_css_animations: false },
        extensions: { extension_dirs: [], preload_scripts: [], inpage_devtools: false },
        window: {
          mode: kind === 'headless' ? 'headless' : kind === 'agent_headed' ? 'offscreen_no_activate' : 'normal',
          width: kind === 'game_wasm' ? 1440 : 1280,
          height: kind === 'game_wasm' ? 900 : 800,
          muted: kind === 'headless' || kind === 'agent_headed',
          gpu_accelerated: kind !== 'headless',
          wasm_optimized: kind === 'game_wasm',
          possession_tier: 'tier3_baseline',
          max_memory_mb: null,
          capture_protection: 'none',
        },
        access: { enable_cdp: true, cdp_port: 0, allow_mcp: true, metadata: {}, cdp_gateway_enabled: true, idle_timeout_secs: 0 },
        created_at: now,
        updated_at: now,
      };
      s.avatars.unshift(base);
      s.addJournal('create', id, `按预设 ${kind} 创建化身「${base.name}」`);
      return structuredClone(base);
    }

    case 'kernel.list':
      return structuredClone(s.kernels);

    case 'kernel.matrix':
      return structuredClone(s.matrix);

    case 'kernel.install_hint': {
      const target = p.target || 'all';
      const arg = target === 'all' ? 'chromium firefox webkit' : target;
      return { command: `$env:PLAYWRIGHT_BROWSERS_PATH='C:\\Avalokite\\kernels'; playwright install ${arg}` };
    }

    case 'recipe.list':
      return structuredClone(s.recipes);

    case 'recipe.upsert': {
      const raw = p && typeof p.recipe === 'object' && p.recipe !== null ? p.recipe : p;
      const id = String(raw?.id || '').trim();
      const name = String(raw?.name || '').trim();
      if (!id || !name) throw new Error('recipe id and name are required');
      const saved = {
        id,
        name,
        kernel_kind: String(raw.kernel_kind || 'external_chromium'),
        category: String(raw.category || 'custom'),
        is_custom: true,
        description: String(raw.description || raw.notes || '用户自定义接管配方'),
        verification_status: String(raw.verification_status || 'experimental'),
        detect_exe_names: Array.isArray(raw.detect_exe_names)
          ? raw.detect_exe_names.map((x) => String(x).trim()).filter(Boolean)
          : [],
        default_install_paths: Array.isArray(raw.default_install_paths) ? [...raw.default_install_paths] : [],
        user_data_dir_flag: raw.user_data_dir_flag === '' ? null : (raw.user_data_dir_flag ?? '--user-data-dir'),
        cdp_port_flag: raw.cdp_port_flag === '' ? null : (raw.cdp_port_flag ?? '--remote-debugging-port'),
        proxy_flag: raw.proxy_flag === '' ? null : (raw.proxy_flag ?? '--proxy-server'),
        ua_flag: raw.ua_flag === '' ? null : (raw.ua_flag ?? '--user-agent'),
        extra_args: Array.isArray(raw.extra_args) ? [...raw.extra_args] : ['--no-first-run'],
        isolate_env_dirs: Boolean(raw.isolate_env_dirs),
        recommend_local_proxy: Boolean(raw.recommend_local_proxy),
        recommend_tier2_hook: Boolean(raw.recommend_tier2_hook),
        associated_schemes: Array.isArray(raw.associated_schemes) ? [...raw.associated_schemes] : ['http', 'https'],
        default_mobile_ua: raw.default_mobile_ua ? String(raw.default_mobile_ua).trim() : null,
        notes: String(raw.notes || ''),
      };
      const idx = s.recipes.findIndex((r) => r.id === id);
      if (idx >= 0) s.recipes[idx] = saved;
      else s.recipes.push(saved);
      s.addJournal('recipe_upsert', null, `保存自定义接管配方「${saved.name}」`, saved.id);
      return structuredClone(saved);
    }

    case 'recipe.delete': {
      const id = String(p.id || '').trim();
      if (!id) throw new Error('recipe id is required');
      const target = s.recipes.find((r) => r.id === id);
      if (!target) throw new Error(`Recipe not found: ${id}`);
      if (!target.is_custom) throw new Error(`Cannot delete built-in recipe: ${id}`);
      s.recipes = s.recipes.filter((r) => r.id !== id);
      s.addJournal('recipe_delete', null, `移除自定义接管配方「${target.name}」`, id);
      return { deleted: id };
    }

    case 'takeover.probe_binary': {
      const input_path = String(p.path || '').trim();
      if (!input_path) throw new Error('path is required');
      const low = input_path.toLowerCase();
      const isExe = low.endsWith('.exe');
      const cleanDir = input_path.replace(/[\\/]+$/, '');
      const leaf = cleanDir.split(/[\\/]/).filter(Boolean).pop() || 'browser.exe';
      const stem = leaf.replace(/\.exe$/i, '') || 'custom-browser';
      const slug = stem.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'custom';

      const matchRule = [
        { re: /360se|360安全/, family: 'dualcore_chromium', recipeId: '360-se', exe: '360se.exe', markers: ['360se.exe', 'chrome.dll', 'ie_trident_bridge.dll', 'resources.pak'], cdp: true, ext: true, env: true, note: '识别为 360安全浏览器双核架构（Blink + Trident），建议开启环境目录隔离与本地微代理。' },
        { re: /360chrome|360极速/, family: 'dualcore_chromium', recipeId: '360-chrome', exe: '360ChromeX.exe', markers: ['360ChromeX.exe', 'chrome.dll', 'chrome_100_percent.pak'], cdp: true, ext: true, env: true, note: '识别为 360极速浏览器 Chromium 内核，兼容独立 --user-data-dir 与 CDP。' },
        { re: /qqbrowser|qq浏览器/, family: 'dualcore_chromium', recipeId: 'qq-browser', exe: 'QQBrowser.exe', markers: ['QQBrowser.exe', 'chrome.dll', 'qbcore.dll', 'resources.pak'], cdp: true, ext: true, env: true, note: '识别为腾讯 QQ浏览器双核架构，建议开启 APPDATA/LOCALAPPDATA 环境隔离防止串号。' },
        { re: /sogou|搜狗/, family: 'dualcore_chromium', recipeId: 'sogou-explorer', exe: 'SogouExplorer.exe', markers: ['SogouExplorer.exe', 'chrome.dll', 'secore.dll'], cdp: true, ext: false, env: true, note: '识别为搜狗高速浏览器双核架构，建议启用环境目录隔离与本地微代理。' },
        { re: /ucbrowser|uc浏览器/, family: 'dualcore_chromium', recipeId: 'uc-browser', exe: 'UCBrowser.exe', markers: ['UCBrowser.exe', 'chrome.dll', 'resources.pak'], cdp: true, ext: true, env: true, note: '识别为 UC浏览器桌面版，建议开启环境目录隔离与微代理改写。' },
        { re: /2345/, family: 'dualcore_chromium', recipeId: '2345-explorer', exe: '2345Explorer.exe', markers: ['2345Explorer.exe', 'chrome.dll', 'resources.pak'], cdp: true, ext: true, env: true, note: '识别为 2345加速浏览器双核架构，推荐开启环境隔离。' },
        { re: /liebao|猎豹/, family: 'dualcore_chromium', recipeId: 'liebao-browser', exe: 'liebao.exe', markers: ['liebao.exe', 'chrome.dll', 'resources.pak'], cdp: true, ext: true, env: true, note: '识别为猎豹安全浏览器双核架构，推荐开启环境隔离与本地微代理。' },
        { re: /electron|cef|asar/, family: 'electron_cef', recipeId: 'electron-generic', exe: 'electron.exe', markers: ['libcef.dll', 'resources/app.asar', 'v8_context_snapshot.bin'], cdp: true, ext: false, env: true, note: '检测到 Electron/CEF 运行时特征，推荐开启环境隔离与本地微代理。' },
        { re: /firefox|librewolf|waterfox|gecko/, family: 'gecko', recipeId: 'firefox-gecko', exe: 'firefox.exe', markers: ['firefox.exe', 'xul.dll', 'omni.ja'], cdp: false, ext: false, env: false, note: '检测到 Mozilla Gecko 引擎（xul.dll / omni.ja），使用 -profile + -no-remote 隔离；不支持 CDP。' },
        { re: /webkit|playwright\.exe/, family: 'webkit', recipeId: 'webkit-playwright', exe: 'Playwright.exe', markers: ['Playwright.exe', 'WebKit2.dll', 'JavaScriptCore.dll'], cdp: false, ext: false, env: true, note: '检测到 Windows WebKit 运行时特征，不支持扩展与 CDP。' },
        { re: /brave/, family: 'chromium', recipeId: 'brave-browser', exe: 'brave.exe', markers: ['brave.exe', 'chrome.dll', 'brave_resources.pak'], cdp: true, ext: true, env: false, note: '识别为 Brave Chromium 浏览器，完整支持独立数据目录、CDP 与扩展。' },
        { re: /vivaldi/, family: 'chromium', recipeId: 'vivaldi-browser', exe: 'vivaldi.exe', markers: ['vivaldi.exe', 'chrome.dll', 'vivaldi_resources.pak'], cdp: true, ext: true, env: false, note: '识别为 Vivaldi Chromium 浏览器，完整支持独立数据目录与 CDP。' },
        { re: /opera/, family: 'chromium', recipeId: 'opera-browser', exe: 'opera.exe', markers: ['opera.exe', 'chrome.dll', 'opera.pak'], cdp: true, ext: true, env: false, note: '识别为 Opera Chromium 浏览器，支持独立目录与 CDP。' },
        { re: /msedge|edge/, family: 'chromium', recipeId: 'edge-installed', exe: 'msedge.exe', markers: ['msedge.exe', 'msedge.dll', 'resources.pak'], cdp: true, ext: true, env: false, note: '识别为 Microsoft Edge，完整支持独立目录、CDP 与扩展挂载。' },
        { re: /chrome/, family: 'chromium', recipeId: 'chrome-installed', exe: 'chrome.exe', markers: ['chrome.exe', 'chrome.dll', 'resources.pak', 'icudtl.dat'], cdp: true, ext: true, env: false, note: '识别为标准 Chromium / Google Chrome 内核，完整支持所有隔离与调试能力。' },
      ].find((rule) => rule.re.test(low));

      const executable_path = isExe ? input_path : `${cleanDir}\\${matchRule ? matchRule.exe : 'chrome.exe'}`;
      const matchedRecipe = matchRule ? s.recipes.find((r) => r.id === matchRule.recipeId) : null;

      const engine_family = matchRule ? matchRule.family : 'chromium';
      const detected_markers = matchRule
        ? matchRule.markers
        : [isExe ? leaf : 'chrome.exe', 'chrome.dll', 'resources.pak', 'icudtl.dat', 'v8_context_snapshot.bin'];
      const supports_cdp_likely = matchRule ? matchRule.cdp : true;
      const supports_extensions_likely = matchRule ? matchRule.ext : true;
      const recommend_env_isolation = matchRule ? matchRule.env : false;
      const notes = matchRule
        ? matchRule.note
        : `未命中内置品牌规则，已按便携 Chromium 特征动态合成接管配方（${stem}），支持隔离数据目录与 CDP；可运行实机探针验证。`;

      const synthesized_recipe = matchedRecipe
        ? structuredClone(matchedRecipe)
        : {
            id: `synth-${slug}`,
            name: `${stem}（动态合成接管配方）`,
            kernel_kind: engine_family === 'gecko' ? 'gecko' : engine_family === 'webkit' ? 'webkit' : engine_family === 'electron_cef' ? 'electron' : 'external_chromium',
            category: 'custom',
            is_custom: true,
            description: `由静态引擎识别为 ${stem} 自动合成的通用接管配方。`,
            verification_status: 'experimental',
            detect_exe_names: [isExe ? leaf : 'chrome.exe'],
            default_install_paths: [executable_path],
            user_data_dir_flag: engine_family === 'gecko' ? '-profile' : '--user-data-dir',
            cdp_port_flag: supports_cdp_likely ? '--remote-debugging-port' : null,
            proxy_flag: engine_family === 'gecko' ? null : '--proxy-server',
            ua_flag: engine_family === 'gecko' ? null : '--user-agent',
            extra_args: engine_family === 'gecko' ? ['-no-remote'] : ['--no-first-run', '--no-default-browser-check'],
            isolate_env_dirs: recommend_env_isolation,
            recommend_local_proxy: recommend_env_isolation || !supports_cdp_likely,
            recommend_tier2_hook: false,
            associated_schemes: ['http', 'https'],
            default_mobile_ua: 'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36',
            notes,
          };

      return {
        input_path,
        executable_path,
        engine_family,
        detected_markers,
        matched_recipe_id: matchedRecipe ? matchedRecipe.id : null,
        synthesized_recipe,
        supports_cdp_likely,
        supports_extensions_likely,
        recommend_env_isolation,
        notes,
      };
    }

    case 'takeover.live_probe': {
      const executable_path = String(p.executable_path || '').trim();
      if (!executable_path) throw new Error('executable_path is required');
      const low = executable_path.toLowerCase();
      const isolate = Boolean(p.isolate_env_dirs);
      const isGecko = /firefox|librewolf|waterfox/.test(low);
      const isWebkit = /webkit|playwright\.exe/.test(low);
      const cdp_available = !isGecko && !isWebkit;
      const ua_override_ok = !isWebkit;
      const cdp_browser = cdp_available
        ? (low.includes('msedge') ? 'Edg/131.0.2903.70' : low.includes('360') ? 'Chromium/122.0.6261.95 (360)' : 'Chrome/131.0.6778.86')
        : null;
      const note = cdp_available
        ? `安全隔离临时目录启动成功（env_isolated=${isolate}），CDP /json/version 与 UA 覆盖均已实测通过并自动回收临时进程。`
        : isGecko
          ? 'Gecko 进程隔离启动成功（-profile + user.js）；Firefox 不支持 CDP，UA/代理通过 user.js 生效。'
          : 'WebKit 进程启动成功；不支持 CDP 与外部 UA 命令行覆盖。';
      return {
        executable_path,
        launched: true,
        cdp_available,
        cdp_browser,
        ua_override_ok,
        duration_ms: cdp_available ? 418 : 612,
        note,
      };
    }

    case 'takeover.inspect': {
      const dir = String(p.dir || '');
      const isGecko = dir.toLowerCase().includes('firefox');
      return {
        source_dir: dir,
        detected_kind: isGecko ? 'gecko' : 'external_chromium',
        has_cookies_db: true,
        has_bookmarks: !isGecko,
        bookmark_count: isGecko ? 0 : 42,
        has_preferences: true,
        has_local_state: !isGecko,
        has_abe_key: !isGecko,
        extension_ids: isGecko ? [] : ['cjpalhdlnbpafiamejdnhcphjbkeiagm', 'gighmmpiobklfepjocnamgkkbiglidom'],
        cache_bytes: 128 * 1024 * 1024,
        total_bytes: 286 * 1024 * 1024,
      };
    }

    case 'takeover.create': {
      const rec = s.recipes.find((r) => r.id === p.recipe_id) || s.recipes[0];
      const id = uid('avk');
      const now = nowIso();
      const mobile = Boolean(p.mobile_emulation);
      const profile = {
        id,
        name: p.name || `${rec.name} 接管实例`,
        dojo: '接管道场',
        tags: [`recipe:${rec.id}`, ...(mobile ? ['mobile-ua'] : [])],
        notes: `接管自 ${p.executable_path}`,
        preset: 'custom',
        kernel: {
          kind: rec.kernel_kind,
          kernel_id: null,
          executable_path: p.executable_path,
          recipe_id: rec.id,
          extra_args: ['--no-first-run'],
          env_vars: {},
          startup_urls: [],
          mote_html_path: null,
        },
        home: {
          data_dir: `C:\\Users\\User\\AppData\\Local\\Avalokite\\avatars\\${id}`,
          taken_over_from: p.source_profile_dir || null,
          isolate_env_dirs: Boolean(rec.isolate_env_dirs),
          cache_dir: null,
          ephemeral: false,
          downloads_dir: null,
        },
        network: {
          proxy_url: null,
          proxy_bypass: ['127.0.0.1', 'localhost'],
          use_local_proxy: Boolean(rec.recommend_local_proxy || mobile),
          seclusion_offline: false,
          block_webrtc_leak: false,
          host_overrides: {},
          blocked_hosts: [],
          latency_ms: 0,
          rewrite_rules: mobile && rec.default_mobile_ua
            ? [{ id: uid('rule'), name: `${rec.name} 手机版 UA 覆盖`, enabled: true, url_pattern: '*', set_request_headers: { 'User-Agent': rec.default_mobile_ua }, set_response_headers: {}, replace_status: null, replace_content_type: null, replace_body: null }]
            : [],
        },
        identity: {
          user_agent: mobile ? rec.default_mobile_ua : null,
          sync_client_hints: true,
          platform: mobile ? 'Linux armv8l' : null,
          accept_language: null,
          locale: 'zh-CN',
          timezone: 'Asia/Shanghai',
          viewport_width: mobile ? 390 : null,
          viewport_height: mobile ? 844 : null,
          device_scale_factor: mobile ? 3.0 : null,
          is_mobile: mobile,
          hardware_concurrency: null,
          device_memory_gb: null,
          font_allowlist: [],
          webgl_vendor: null,
          webgl_renderer: null,
          canvas_noise_seed: null,
          hide_webdriver: false,
          client_rects_noise_seed: null,
          block_webrtc_js: false,
          sanitize_media_devices: false,
        },
        extensions: { extension_dirs: [], preload_scripts: [] },
        window: { mode: 'normal', width: mobile ? 460 : 1280, height: mobile ? 860 : 800, muted: false, gpu_accelerated: true, wasm_optimized: false, possession_tier: 'tier3_baseline', max_memory_mb: null },
        access: { enable_cdp: true, cdp_port: 0, allow_mcp: true, metadata: {} },
        created_at: now,
        updated_at: now,
      };
      s.avatars.unshift(profile);
      s.addJournal('takeover', id, `接管外部浏览器「${profile.name}」`, `recipe=${rec.id} mobile=${mobile}`);
      return structuredClone(profile);
    }

    case 'tab.list':
      return structuredClone(s.tabsByAvatar.get(p.id) || []);

    case 'tab.open': {
      const list = s.tabsByAvatar.get(p.id) || [];
      const tab = { id: uid('tab'), type: 'page', title: p.url, url: p.url };
      list.push(tab);
      s.tabsByAvatar.set(p.id, list);
      return structuredClone(tab);
    }

    case 'tab.close': {
      const list = (s.tabsByAvatar.get(p.id) || []).filter((t) => t.id !== p.tab_id);
      s.tabsByAvatar.set(p.id, list);
      return { result: 'Target is closing' };
    }

    case 'tab.navigate': {
      const list = s.tabsByAvatar.get(p.id) || [];
      const target = list.find((t) => !p.tab_id || t.id === p.tab_id);
      if (target) {
        target.url = p.url;
        target.title = `Navigated: ${p.url}`;
      }
      return { frameId: 'preview-frame', url: p.url };
    }

    case 'cookie.list':
      return structuredClone(s.cookiesByAvatar.get(p.id) || []);

    case 'cookie.set': {
      const list = s.cookiesByAvatar.get(p.id) || [];
      const arr = Array.isArray(p.cookies) ? p.cookies : p.cookie ? [p.cookie] : [];
      for (const c of arr) {
        const idx = list.findIndex((x) => x.name === c.name && x.domain === c.domain);
        if (idx >= 0) list[idx] = { ...list[idx], ...c };
        else list.push({ path: '/', httpOnly: false, secure: false, ...c });
      }
      s.cookiesByAvatar.set(p.id, list);
      return { injected: arr.length };
    }

    case 'cookie.delete': {
      const list = (s.cookiesByAvatar.get(p.id) || []).filter(
        (x) => !(x.name === p.name && (!p.domain || x.domain === p.domain))
      );
      s.cookiesByAvatar.set(p.id, list);
      return { ok: true };
    }

    case 'cache.clear':
      s.addJournal('cache_clear', p.id, '清空浏览器缓存');
      return { ok: true };

    case 'storage.get':
      return structuredClone(
        s.storageByAvatar.get(p.id) || { origin: 'https://example.org', local_storage: {}, session_storage: {} }
      );

    case 'storage.set': {
      const st = s.storageByAvatar.get(p.id) || { origin: 'https://example.org', local_storage: {}, session_storage: {} };
      if (p.kind === 'session') st.session_storage[p.key] = p.value;
      else st.local_storage[p.key] = p.value;
      s.storageByAvatar.set(p.id, st);
      return { ok: true };
    }

    case 'proxy.seclusion': {
      const av = s.avatars.find((x) => x.id === p.id);
      if (av) {
        av.network.seclusion_offline = Boolean(p.offline);
        if (p.offline) av.network.use_local_proxy = true;
      }
      const logs = s.trafficByAvatar.get(p.id) || [];
      logs.unshift({
        timestamp: nowIso(),
        method: 'SYSTEM',
        target: 'seclusion-toggle',
        status: p.offline ? '503 SECLUDED' : '200 ONLINE',
        matched_rule: null,
      });
      s.trafficByAvatar.set(p.id, logs);
      return { offline: Boolean(p.offline) };
    }

    case 'proxy.rules_set': {
      const av = s.avatars.find((x) => x.id === p.id);
      if (av) {
        av.network.rewrite_rules = structuredClone(p.rules || []);
        if (av.network.rewrite_rules.length) av.network.use_local_proxy = true;
      }
      return { ok: true };
    }

    case 'proxy.traffic':
      return structuredClone((s.trafficByAvatar.get(p.id) || []).slice(0, p.limit || 50));

    case 'debug.screenshot': {
      const av = s.avatars.find((x) => x.id === p.id);
      const st = s.states.get(p.id);
      if (!av || !st) throw new Error('Avatar is not running');
      const ci = s.agentCanvasState.get(p.id) || { lastClick: null, typedText: '', lastKey: '', htmlTitle: av.name };
      return renderPreviewScreenshotBase64(av, st, ci);
    }

    case 'agent.click': {
      const ci = s.agentCanvasState.get(p.id) || { lastClick: null, typedText: '', lastKey: '', htmlTitle: 'Preview' };
      ci.lastClick = { x: p.x, y: p.y, button: p.button || 'left' };
      s.agentCanvasState.set(p.id, ci);
      return { ok: true };
    }

    case 'agent.type': {
      const ci = s.agentCanvasState.get(p.id) || { lastClick: null, typedText: '', lastKey: '', htmlTitle: 'Preview' };
      ci.typedText = p.text;
      s.agentCanvasState.set(p.id, ci);
      return { ok: true };
    }

    case 'agent.key': {
      const ci = s.agentCanvasState.get(p.id) || { lastClick: null, typedText: '', lastKey: '', htmlTitle: 'Preview' };
      ci.lastKey = p.key;
      s.agentCanvasState.set(p.id, ci);
      return { ok: true };
    }

    case 'debug.replace_page': {
      const ci = s.agentCanvasState.get(p.id) || { lastClick: null, typedText: '', lastKey: '', htmlTitle: 'Preview' };
      const titleMatch = String(p.html || '').match(/<title>([^<]+)<\/title>/i);
      ci.htmlTitle = titleMatch ? titleMatch[1] : `Replaced HTML (${String(p.html || '').length} chars)`;
      s.agentCanvasState.set(p.id, ci);
      return { ok: true };
    }

    case 'debug.eval':
      return { value: `Preview eval result for: ${p.expression}` };

    case 'debug.cdp_raw':
      return { preview: true, method: p.method, params: p.params || {}, result: { ok: true } };

    case 'debug.procs': {
      const st = s.states.get(p.id);
      if (!st) throw new Error('Avatar is not running');
      return [
        { pid: st.pid, parent_pid: 4120, exe_name: 'chrome.exe (browser)', working_set_mb: 68.4 },
        { pid: st.pid + 12, parent_pid: st.pid, exe_name: 'chrome.exe (gpu-process)', working_set_mb: 44.2 },
        { pid: st.pid + 24, parent_pid: st.pid, exe_name: 'chrome.exe (network-service)', working_set_mb: 21.8 },
        { pid: st.pid + 36, parent_pid: st.pid, exe_name: 'chrome.exe (renderer)', working_set_mb: 29.8 },
      ];
    }

    case 'debug.suspend': {
      const st = s.states.get(p.id);
      if (!st) throw new Error('Avatar is not running');
      st.suspended = true;
      s.addJournal('suspend', p.id, `挂起进程树 (PID ${st.pid})`);
      return { suspended_processes: 4 };
    }

    case 'debug.resume': {
      const st = s.states.get(p.id);
      if (!st) throw new Error('Avatar is not running');
      st.suspended = false;
      s.addJournal('resume', p.id, `恢复进程树 (PID ${st.pid})`);
      return { resumed_processes: 4 };
    }

    case 'debug.modules':
      return [
        { name: 'chrome.exe', path: 'C:\\Avalokite\\kernels\\chromium-1234\\chrome-win\\chrome.exe', base_address: '0x00007ff614000000', size_bytes: 3428352 },
        { name: 'chrome.dll', path: 'C:\\Avalokite\\kernels\\chromium-1234\\chrome-win\\chrome.dll', base_address: '0x00007ff842100000', size_bytes: 218492928 },
        { name: 'ntdll.dll', path: 'C:\\Windows\\System32\\ntdll.dll', base_address: '0x00007ff990100000', size_bytes: 2183168 },
      ];

    case 'debug.memory_map':
      return [
        { base_address: '0x00007ff614000000', size_bytes: 4096, state: 'COMMIT', protect: 'PAGE_READONLY', region_type: 'IMAGE' },
        { base_address: '0x00007ff614001000', size_bytes: 1925120, state: 'COMMIT', protect: 'PAGE_EXECUTE_READ', region_type: 'IMAGE' },
        { base_address: '0x0000020a18000000', size_bytes: 131072, state: 'COMMIT', protect: 'PAGE_READWRITE', region_type: 'PRIVATE' },
      ];

    case 'debug.read_memory': {
      const size = Math.min(1024, Math.max(16, Number(p.size) || 128));
      const addr = String(p.address || '0x00007ff614000000');
      const sample = '4D 5A 90 00 03 00 00 00 04 00 00 00 FF FF 00 00 B8 00 00 00 00 00 00 00 40 00 00 00 00 00 00 00';
      return {
        pid: p.pid || 18420,
        address: addr,
        bytes_read: Math.min(size, 64),
        hex: `${sample} ${sample}`,
        ascii: 'MZ......................@.......MZ......................@.......',
      };
    }

    case 'snapshot.list':
      return structuredClone(
        p.avatar_id ? s.snapshots.filter((x) => x.avatar_id === p.avatar_id) : s.snapshots
      );

    case 'snapshot.freeze': {
      const snapId = uid('snap');
      const curTabs = s.tabsByAvatar.get(p.id) || [];
      const curCookies = s.cookiesByAvatar.get(p.id) || [];
      const curStorage = s.storageByAvatar.get(p.id);
      const snap = {
        id: snapId,
        avatar_id: p.id,
        name: p.name || '快速冻结快照',
        created_at: nowIso(),
        snapshot_dir: `C:\\Users\\User\\AppData\\Local\\Avalokite\\snapshots\\${snapId}`,
        tab_count: curTabs.length,
        cookie_count: curCookies.length,
        storage_origins: curStorage && curStorage.origin ? 1 : 0,
        includes_profile_files: Boolean(p.include_files),
        manifest_sha256: 'a891d20e47bc9104f1e0c44298fc1c149afbf4c8996fb92427ae41e4649b934c',
        notes: p.notes || '',
      };
      s.snapshots.unshift(snap);
      s.snapshotDetails.set(snapId, {
        tabs: curTabs.map((tb) => ({ url: tb.url, title: tb.title || tb.url, scroll_x: 0, scroll_y: 0 })),
        cookies: structuredClone(curCookies),
        storage: curStorage && curStorage.origin ? [structuredClone(curStorage)] : [],
      });
      s.addJournal('snapshot_freeze', p.id, `冻结快照「${snap.name}」(tabs=${snap.tab_count}, cookies=${snap.cookie_count})`);
      return structuredClone(snap);
    }

    case 'snapshot.hot_freeze': {
      const snap = await executePreview('snapshot.freeze', {
        id: p.id,
        name: p.name || '热冻结快照',
        include_files: p.include_files !== false,
        notes: 'hot_freeze',
      });
      const st = s.states.get(p.id);
      let suspended_processes = 0;
      if (st) {
        st.suspended = true;
        suspended_processes = st.process_count || 4;
      }
      s.addJournal('snapshot_hot_freeze', p.id, `热冻结「${snap.name}」并挂起 ${suspended_processes} 个进程`);
      return { snapshot: snap, suspended_processes };
    }

    case 'snapshot.hot_thaw': {
      const st = s.states.get(p.id);
      let resumed_processes = 0;
      let restored = false;
      let nextState = st ? structuredClone(st) : null;
      if (st && st.suspended) {
        st.suspended = false;
        resumed_processes = st.process_count || 4;
        nextState = structuredClone(st);
      } else if (!st) {
        nextState = await executePreview('avatar.launch', { id: p.id });
      }
      if (p.snapshot_id) {
        await executePreview('snapshot.restore', { snapshot_id: p.snapshot_id });
        restored = true;
      }
      s.addJournal('snapshot_hot_thaw', p.id, `一键唤醒化身 (resumed=${resumed_processes}, restored=${restored})`);
      return { resumed_processes, restored, state: nextState };
    }

    case 'snapshot.diff': {
      const aId = String(p.snapshot_a || '');
      const bId = String(p.snapshot_b || '');
      const detA = s.snapshotDetails.get(aId) || { tabs: [], cookies: [], storage: [] };
      const detB = s.snapshotDetails.get(bId) || { tabs: [], cookies: [], storage: [] };

      const urlsA = new Set(detA.tabs.map((tb) => tb.url));
      const urlsB = new Set(detB.tabs.map((tb) => tb.url));
      const tabs_added = detB.tabs.filter((tb) => !urlsA.has(tb.url));
      const tabs_removed = detA.tabs.filter((tb) => !urlsB.has(tb.url));

      const mapCookies = (list) => {
        const m = new Map();
        for (const c of list) {
          if (!c.name) continue;
          const k = `${c.domain || ''}|${c.path || '/'}|${c.name}`;
          m.set(k, { name: c.name, domain: c.domain || '', path: c.path || '/', value: String(c.value ?? '') });
        }
        return m;
      };
      const cA = mapCookies(detA.cookies);
      const cB = mapCookies(detB.cookies);
      const cookies_added = [];
      const cookies_removed = [];
      const cookies_modified = [];
      for (const [k, itemB] of cB.entries()) {
        if (!cA.has(k)) {
          cookies_added.push({ name: itemB.name, domain: itemB.domain, path: itemB.path, old_value: null, new_value: itemB.value });
        } else if (cA.get(k).value !== itemB.value) {
          cookies_modified.push({ name: itemB.name, domain: itemB.domain, path: itemB.path, old_value: cA.get(k).value, new_value: itemB.value });
        }
      }
      for (const [k, itemA] of cA.entries()) {
        if (!cB.has(k)) {
          cookies_removed.push({ name: itemA.name, domain: itemA.domain, path: itemA.path, old_value: itemA.value, new_value: null });
        }
      }

      const origA = new Set(detA.storage.map((o) => o.origin));
      const origB = new Set(detB.storage.map((o) => o.origin));
      const storage_origins_added = [...origB].filter((o) => !origA.has(o)).sort();
      const storage_origins_removed = [...origA].filter((o) => !origB.has(o)).sort();

      return {
        snapshot_a_id: aId,
        snapshot_b_id: bId,
        tabs_added,
        tabs_removed,
        cookies_added,
        cookies_removed,
        cookies_modified,
        storage_origins_added,
        storage_origins_removed,
      };
    }

    case 'snapshot.restore': {
      const snap = s.snapshots.find((x) => x.id === p.snapshot_id);
      if (!snap) throw new Error('Snapshot not found');
      s.addJournal('snapshot_restore', snap.avatar_id, `恢复快照「${snap.name}」`);
      return { snapshot_id: snap.id, restored_files: snap.includes_profile_files ? 12 : 0, cdp: { restored: true } };
    }

    case 'snapshot.delete': {
      const idx = s.snapshots.findIndex((x) => x.id === p.snapshot_id);
      if (idx >= 0) s.snapshots.splice(idx, 1);
      s.snapshotDetails.delete(p.snapshot_id);
      return { ok: true };
    }

    case 'bookmark.list':
      return structuredClone(s.bookmarksByAvatar.get(p.id) || []);

    case 'bookmark.add': {
      const url = String(p.url || '').trim();
      if (!url) throw new Error('bookmark url is required');
      const list = s.bookmarksByAvatar.get(p.id) || [];
      const item = {
        id: uid('bm'),
        folder: String(p.folder || 'bookmark_bar').trim() || 'bookmark_bar',
        name: String(p.name || url).trim() || url,
        url,
        date_added: nowIso(),
      };
      list.unshift(item);
      s.bookmarksByAvatar.set(p.id, list);
      return structuredClone(item);
    }

    case 'bookmark.delete': {
      const list = s.bookmarksByAvatar.get(p.id) || [];
      const next = list.filter((b) => b.url !== p.url);
      const removed = list.length - next.length;
      s.bookmarksByAvatar.set(p.id, next);
      return { removed };
    }

    case 'bookmark.merge': {
      const list = s.bookmarksByAvatar.get(p.id) || [];
      const existing = new Set(list.map((b) => b.url));
      const samples = [
        { folder: 'bookmark_bar/Imported', name: 'MDN Web Docs', url: 'https://developer.mozilla.org/' },
        { folder: 'bookmark_bar/Imported', name: 'Example Domain', url: 'https://example.org/' },
      ];
      let added = 0;
      let skipped = 0;
      for (const sm of samples) {
        if (existing.has(sm.url)) {
          skipped += 1;
        } else {
          list.push({ id: uid('bm'), ...sm, date_added: nowIso() });
          existing.add(sm.url);
          added += 1;
        }
      }
      s.bookmarksByAvatar.set(p.id, list);
      s.addJournal('bookmark_merge', p.id, `合并外部书签 (+${added}, 跳过 ${skipped})`, String(p.source_dir || ''));
      return { added, skipped };
    }

    case 'bookmark.export_html': {
      const list = s.bookmarksByAvatar.get(p.id) || [];
      const lines = [
        '<!DOCTYPE NETSCAPE-Bookmark-file-1>',
        '<!-- Generated by Avalokite Preview -->',
        '<META HTTP-EQUIV="Content-Type" CONTENT="text/html; charset=UTF-8">',
        '<TITLE>Bookmarks</TITLE>',
        '<H1>Bookmarks</H1>',
        '<DL><p>',
        ...list.map((b) => `    <DT><A HREF="${String(b.url).replace(/"/g, '&quot;')}">${String(b.name || b.url).replace(/</g, '&lt;')}</A>`),
        '</DL><p>',
      ];
      return { html: lines.join('\n'), count: list.length };
    }

    case 'bookmark.import_html': {
      const html = String(p.html || '');
      const list = s.bookmarksByAvatar.get(p.id) || [];
      const existing = new Set(list.map((b) => b.url));
      const re = /<A\b[^>]*HREF=["']([^"']+)["'][^>]*>([^<]*)<\/A>/gi;
      let added = 0;
      let skipped = 0;
      let m;
      while ((m = re.exec(html)) !== null) {
        const url = m[1].trim();
        const name = (m[2] || url).trim();
        if (!url) continue;
        if (existing.has(url)) {
          skipped += 1;
        } else {
          list.push({ id: uid('bm'), folder: 'bookmark_bar', name, url, date_added: nowIso() });
          existing.add(url);
          added += 1;
        }
      }
      s.bookmarksByAvatar.set(p.id, list);
      return { added, skipped, imported: added };
    }

    case 'history.list': {
      const all = s.historyByAvatar.get(p.id) || [];
      const q = String(p.query || '').trim().toLowerCase();
      const limit = Math.max(1, Number(p.limit) || 100);
      const filtered = q
        ? all.filter((h) => h.url.toLowerCase().includes(q) || h.title.toLowerCase().includes(q))
        : all;
      const domMap = new Map();
      for (const h of filtered) {
        const prev = domMap.get(h.domain) || { domain: h.domain, total_visits: 0, url_count: 0 };
        prev.total_visits += Math.max(1, h.visit_count || 1);
        prev.url_count += 1;
        domMap.set(h.domain, prev);
      }
      const top_domains = [...domMap.values()].sort((a, b) => b.total_visits - a.total_visits).slice(0, 20);
      return {
        entries: structuredClone(filtered.slice(0, limit)),
        top_domains,
        total_urls_scanned: all.length,
      };
    }

    case 'extension.list': {
      const av = s.avatars.find((x) => x.id === p.id);
      const base = structuredClone(s.extensionsByAvatar.get(p.id) || []);
      const dirs = av?.extensions?.extension_dirs || [];
      for (const d of dirs) {
        if (!base.some((e) => e.dir === d)) {
          const leaf = d.split(/[\\/]/).filter(Boolean).pop() || 'unpacked-ext';
          base.push({
            dir: d,
            name: leaf,
            version: '1.0.0',
            description: 'Configured unpacked extension directory (Preview).',
            manifest_version: 3,
            permissions: ['storage'],
            valid: true,
            error: null,
          });
        }
      }
      return base;
    }

    case 'extension.inspect_dir': {
      const dir = String(p.dir || '').trim();
      if (!dir) throw new Error('dir is required');
      const invalid = dir.toLowerCase().includes('invalid') || dir.toLowerCase().includes('missing');
      const leaf = dir.split(/[\\/]/).filter(Boolean).pop() || 'custom-ext';
      return {
        dir,
        name: invalid ? '' : leaf,
        version: invalid ? '' : '1.0.0',
        description: invalid ? '' : 'Parsed unpacked Chrome extension manifest (Preview).',
        manifest_version: invalid ? null : 3,
        permissions: invalid ? [] : ['storage', 'tabs'],
        valid: !invalid,
        error: invalid ? 'manifest.json not found in directory' : null,
      };
    }

    case 'cookie.export_netscape': {
      const list = s.cookiesByAvatar.get(p.id) || [];
      const rows = [
        '# Netscape HTTP Cookie File',
        '# Generated by Avalokite',
        '# domain\tflag\tpath\tsecure\texpiration\tname\tvalue',
        ...list.map((c) => {
          const dom = String(c.domain || '');
          const col0 = c.httpOnly ? `#HttpOnly_${dom}` : dom;
          const flag = dom.startsWith('.') ? 'TRUE' : 'FALSE';
          const secure = c.secure ? 'TRUE' : 'FALSE';
          const exp = c.expires ? Math.floor(Number(c.expires)) : 0;
          return `${col0}\t${flag}\t${c.path || '/'}\t${secure}\t${exp}\t${c.name}\t${c.value ?? ''}`;
        }),
      ];
      return { text: `${rows.join('\n')}\n`, count: list.length };
    }

    case 'cookie.import_netscape': {
      const text = String(p.text || '');
      const parsed = [];
      for (const rawLine of text.split(/\r?\n/)) {
        const line = rawLine.trim();
        if (!line) continue;
        let httpOnly = false;
        let body = line;
        if (/^#HttpOnly_/i.test(line)) {
          httpOnly = true;
          body = line.slice(10);
        } else if (line.startsWith('#')) {
          continue;
        }
        const cols = body.split('\t');
        if (cols.length < 7) continue;
        const domainRaw = cols[0].trim();
        const sub = cols[1].trim().toUpperCase() === 'TRUE';
        const pathVal = cols[2].trim() || '/';
        const secure = cols[3].trim().toUpperCase() === 'TRUE';
        const expires = Number(cols[4].trim()) || 0;
        const name = cols[5].trim();
        const value = cols.slice(6).join('\t');
        if (!domainRaw || !name) continue;
        const domain = sub && !domainRaw.startsWith('.') ? `.${domainRaw}` : domainRaw;
        parsed.push({ name, value, domain, path: pathVal, secure, httpOnly, ...(expires > 0 ? { expires } : {}) });
      }
      const res = parsed.length ? await executePreview('cookie.set', { id: p.id, cookies: parsed }) : { injected: 0 };
      return { parsed: parsed.length, injected: res.injected };
    }

    case 'library.list': {
      const kind = p.kind ? String(p.kind) : '';
      const out = kind ? s.componentTemplates.filter((x) => x.kind === kind) : s.componentTemplates;
      return structuredClone(out);
    }

    case 'library.upsert': {
      const tpl = structuredClone(p.template || p);
      if (!tpl.id) tpl.id = uid('tpl:custom');
      tpl.builtin = false;
      const idx = s.componentTemplates.findIndex((x) => x.id === tpl.id);
      if (idx >= 0) s.componentTemplates[idx] = tpl;
      else s.componentTemplates.push(tpl);
      return structuredClone(tpl);
    }

    case 'library.delete': {
      const tpl = s.componentTemplates.find((x) => x.id === p.id);
      if (!tpl) throw new Error('Template not found');
      if (tpl.builtin) throw new Error('Cannot delete built-in component template');
      s.componentTemplates = s.componentTemplates.filter((x) => x.id !== p.id);
      return { ok: true };
    }

    case 'library.apply': {
      const av = s.avatars.find((x) => x.id === p.avatar_id);
      const tpl = s.componentTemplates.find((x) => x.id === p.template_id);
      if (!av) throw new Error('Avatar not found');
      if (!tpl) throw new Error('Template not found');
      if (tpl.kind === 'identity') {
        av.identity = { ...av.identity, ...structuredClone(tpl.payload) };
      } else if (tpl.kind === 'network') {
        av.network = { ...av.network, ...structuredClone(tpl.payload) };
      } else if (tpl.kind === 'script') {
        if (!av.extensions) av.extensions = { extension_dirs: [], preload_scripts: [] };
        const sc = structuredClone(tpl.payload);
        const idx = av.extensions.preload_scripts.findIndex((x) => x.id === sc.id);
        if (idx >= 0) av.extensions.preload_scripts[idx] = sc;
        else av.extensions.preload_scripts.push(sc);
      } else if (tpl.kind === 'rewrite') {
        if (!av.network) av.network = { rewrite_rules: [] };
        const rl = structuredClone(tpl.payload);
        const idx = av.network.rewrite_rules.findIndex((x) => x.id === rl.id);
        if (idx >= 0) av.network.rewrite_rules[idx] = rl;
        else av.network.rewrite_rules.push(rl);
        av.network.use_local_proxy = true;
      }
      av.updated_at = nowIso();
      s.addJournal('library_apply', av.id, `套用积木「${tpl.name}」到「${av.name}」`);
      return structuredClone(av);
    }

    case 'kernel.install_start': {
      const target = String(p.target || 'chromium');
      const taskId = uid('kinst');
      const arg = target === 'all' ? 'chromium firefox webkit' : target;
      const task = {
        task_id: taskId,
        target,
        status: 'running',
        started_at: nowIso(),
        finished_at: null,
        exit_code: null,
        proxy_url: p.proxy_url || null,
        command: `playwright install ${arg}`,
        log_tail: [
          `[preview] PLAYWRIGHT_BROWSERS_PATH=C:\\Avalokite\\kernels`,
          `[preview] Resolving browser revision for ${arg}...`,
          `[preview] Downloading archive (preview simulation)...`,
        ].join('\n'),
        _polls: 0,
      };
      s.installTasks.set(taskId, task);
      s.addJournal('kernel_install', null, `启动 Playwright 内核拉取任务: ${target}`, taskId);
      return {
        task_id: task.task_id,
        status: task.status,
        target: task.target,
        command: task.command,
      };
    }

    case 'kernel.install_status': {
      const advance = (t) => {
        if (t.status === 'running') {
          t._polls = (t._polls || 0) + 1;
          if (t._polls >= 2) {
            t.status = 'succeeded';
            t.exit_code = 0;
            t.finished_at = nowIso();
            t.log_tail += `\n[preview] Extracted ${t.target} successfully into C:\\Avalokite\\kernels.`;
          } else {
            t.log_tail += `\n[preview] Verifying checksum & extracting ${t.target} (65%)...`;
          }
        }
        const { _polls, ...pub } = t;
        return structuredClone(pub);
      };
      if (p.task_id) {
        const t = s.installTasks.get(p.task_id);
        return { tasks: t ? [advance(t)] : [] };
      }
      return { tasks: [...s.installTasks.values()].reverse().map(advance) };
    }

    case 'takeover.discover_profiles':
      return structuredClone(s.discoveredProfiles);

    case 'identity.verify': {
      const av = s.avatars.find((x) => x.id === p.id);
      if (!av) throw new Error(`Avatar not found: ${p.id}`);
      const id = av.identity || {};
      const items = [
        {
          field: 'userAgent',
          expected: id.user_agent || null,
          actual: id.user_agent || 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/131.0.0.0',
          status: id.user_agent ? 'PASS' : 'SKIP',
          detail: null,
        },
        {
          field: 'userAgentData.mobile',
          expected: id.user_agent && id.sync_client_hints ? String(Boolean(id.is_mobile)) : null,
          actual: String(Boolean(id.is_mobile)),
          status: id.user_agent && id.sync_client_hints ? 'PASS' : 'SKIP',
          detail: null,
        },
        {
          field: 'timezone',
          expected: id.timezone || null,
          actual: id.timezone || 'Asia/Shanghai',
          status: id.timezone ? 'PASS' : 'SKIP',
          detail: null,
        },
        {
          field: 'language',
          expected: id.locale || (id.accept_language ? id.accept_language.split(',')[0] : null),
          actual: id.locale || 'zh-CN',
          status: id.locale || id.accept_language ? 'PASS' : 'SKIP',
          detail: null,
        },
        {
          field: 'platform',
          expected: id.platform || null,
          actual: id.platform || 'Win32',
          status: id.platform ? 'PASS' : 'SKIP',
          detail: null,
        },
        {
          field: 'hardwareConcurrency',
          expected: id.hardware_concurrency != null ? String(id.hardware_concurrency) : null,
          actual: String(id.hardware_concurrency ?? 8),
          status: id.hardware_concurrency != null ? 'PASS' : 'SKIP',
          detail: null,
        },
        {
          field: 'deviceMemory',
          expected: id.device_memory_gb != null ? String(id.device_memory_gb) : null,
          actual: String(id.device_memory_gb ?? 8),
          status: id.device_memory_gb != null ? 'PASS' : 'SKIP',
          detail: null,
        },
        {
          field: 'screen',
          expected: id.screen_width || id.screen_height ? `${id.screen_width || '*'}x${id.screen_height || '*'}` : null,
          actual: `${id.screen_width || 1920}x${id.screen_height || 1080}`,
          status: id.screen_width || id.screen_height ? 'PASS' : 'SKIP',
          detail: null,
        },
        {
          field: 'webglVendor',
          expected: id.webgl_vendor || null,
          actual: id.webgl_vendor || 'Google Inc. (NVIDIA)',
          status: id.webgl_vendor ? 'PASS' : 'SKIP',
          detail: null,
        },
        {
          field: 'webglRenderer',
          expected: id.webgl_renderer || null,
          actual: id.webgl_renderer || 'ANGLE (NVIDIA, Direct3D11 vs_5_0 ps_5_0)',
          status: id.webgl_renderer ? 'PASS' : 'SKIP',
          detail: null,
        },
        {
          field: 'webdriver',
          expected: id.hide_webdriver ? 'false' : null,
          actual: id.hide_webdriver ? 'false' : 'true',
          status: id.hide_webdriver ? 'PASS' : 'SKIP',
          detail: null,
        },
        {
          field: 'fontAllowlist',
          expected: (id.font_allowlist || []).length ? `shield active (${id.font_allowlist.length} fonts)` : null,
          actual: (id.font_allowlist || []).length ? 'wrapped=true, unlisted_blocked=true' : 'wrapped=false',
          status: (id.font_allowlist || []).length ? 'PASS' : 'SKIP',
          detail: null,
        },
        {
          field: 'blockBatteryApi',
          expected: id.block_battery_api ? 'blocked' : null,
          actual: id.block_battery_api ? 'blocked' : 'exposed',
          status: id.block_battery_api ? 'PASS' : 'SKIP',
          detail: null,
        },
      ];
      const passed = items.filter((x) => x.status === 'PASS').length;
      const diff = items.filter((x) => x.status === 'DIFF').length;
      const skipped = items.filter((x) => x.status === 'SKIP').length;
      return {
        checked_at: nowIso(),
        all_passed: diff === 0,
        passed,
        diff,
        skipped,
        items,
        raw_probe: { preview: true },
      };
    }

    case 'agent.dom_snapshot': {
      const av = s.avatars.find((x) => x.id === p.id);
      if (!av || !s.states.has(p.id)) throw new Error('Avatar is not running');
      const tabs = s.tabsByAvatar.get(p.id) || [];
      const activeTab = tabs[0] || { url: 'https://example.org/', title: 'Example Domain' };
      const nodes = [
        { ref_id: 'e1', tag: 'input', role: 'textbox', text: '', placeholder: 'Search documentation...', href: '', cx: 280, cy: 145, width: 260, height: 34 },
        { ref_id: 'e2', tag: 'button', role: 'button', text: 'Run Query', placeholder: '', href: '', cx: 455, cy: 145, width: 96, height: 34 },
        { ref_id: 'e3', tag: 'a', role: 'link', text: 'More information...', placeholder: '', href: 'https://www.iana.org/domains/example', cx: 190, cy: 290, width: 150, height: 22 },
        { ref_id: 'e4', tag: 'button', role: 'button', text: 'Sign In', placeholder: '', href: '', cx: 820, cy: 48, width: 88, height: 32 },
      ];
      return {
        url: activeTab.url,
        title: activeTab.title || 'Example Domain',
        text_excerpt: 'Example Domain. This domain is for use in illustrative examples in documents.',
        total_interactive: nodes.length,
        nodes: nodes.slice(0, Math.max(1, Number(p.max_nodes) || 80)),
      };
    }

    case 'agent.act': {
      const aid = p.avatar_id || p.id;
      const ci = s.agentCanvasState.get(aid) || { lastClick: null, typedText: '', lastKey: '', htmlTitle: 'Preview', scrollX: 0, scrollY: 0 };
      const coords = { e1: [280, 145], e2: [455, 145], e3: [190, 290], e4: [820, 48] };
      const [cx, cy] = coords[p.target] || [320, 220];
      const act = String(p.action || 'click').toLowerCase();
      const allowedActs = new Set([
        'click', 'double_click', 'right_click', 'hover', 'focus', 'type', 'fill',
        'press', 'select_option', 'check', 'uncheck', 'upload_file', 'back', 'forward', 'reload',
      ]);
      if (!allowedActs.has(act)) {
        throw new Error(`Unsupported agent.act action: ${act}`);
      }
      if (act === 'click' || act === 'double_click' || act === 'right_click' || act === 'hover') {
        ci.lastClick = { x: cx, y: cy, button: act === 'right_click' ? 'right' : 'left' };
      }
      if ((act === 'type' || act === 'fill') && (p.text != null || p.value != null)) {
        ci.typedText = String(p.value ?? p.text);
      }
      if (act === 'press') ci.lastKey = String(p.value ?? p.text ?? 'Enter');
      s.agentCanvasState.set(aid, ci);
      if (s.recordingState.active && (!s.recordingState.avatar_id || s.recordingState.avatar_id === aid)) {
        s.recordingState.steps.push({ command: 'agent.act', params: structuredClone(p), note: `${act} ${p.target || ''}`.trim(), recorded_at: nowIso() });
      }
      return {
        ok: true,
        action: act,
        target: p.target || null,
        tag: p.target === 'e1' ? 'input' : 'button',
        text: p.text ?? p.value ?? '',
        value: p.value ?? p.text ?? null,
        files: Array.isArray(p.files) ? p.files : [],
        smooth: Boolean(p.smooth),
        wait_actionable: Boolean(p.wait_actionable),
        cx,
        cy,
      };
    }

    case 'agent.scroll_wheel': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const ci = s.agentCanvasState.get(aid) || { lastClick: null, typedText: '', lastKey: '', htmlTitle: 'Preview', scrollX: 0, scrollY: 0 };
      const delta_x = Number(p.delta_x) || 0;
      const delta_y = Number(p.delta_y) || 0;
      ci.scrollX = Math.max(0, (ci.scrollX || 0) + delta_x);
      ci.scrollY = Math.max(0, (ci.scrollY || 0) + delta_y);
      s.agentCanvasState.set(aid, ci);
      if (s.recordingState.active && (!s.recordingState.avatar_id || s.recordingState.avatar_id === aid)) {
        s.recordingState.steps.push({ command: 'agent.scroll_wheel', params: structuredClone(p), note: `wheel (${delta_x}, ${delta_y})`, recorded_at: nowIso() });
      }
      return {
        ok: true,
        avatar_id: aid,
        delta_x,
        delta_y,
        smooth: p.smooth !== false,
        scroll_x: ci.scrollX,
        scroll_y: ci.scrollY,
      };
    }

    case 'tab.activate': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const list = s.tabsByAvatar.get(aid) || [];
      const idx = list.findIndex((tb) => tb.id === p.tab_id);
      if (idx < 0) throw new Error(`Tab not found: ${p.tab_id}`);
      const [picked] = list.splice(idx, 1);
      list.unshift(picked);
      s.tabsByAvatar.set(aid, list);
      s.addJournal('tab_activate', aid, `聚焦标签页: ${picked.title || picked.url}`);
      return { ok: true, avatar_id: aid, tab_id: picked.id, activated: true };
    }

    case 'debug.search_memory': {
      const q = String(p.query || '').trim();
      if (!q) throw new Error('search query must not be empty');
      const pid = p.pid || (s.states.get(p.id)?.pid || 18420);
      const asciiSample = p.hex_mode ? 'MZ..AVK.Preview.Match..' : `${q} [Avalokite Heap Match]`;
      const hexSample = Array.from(asciiSample.slice(0, 16))
        .map((ch) => ch.charCodeAt(0).toString(16).padStart(2, '0'))
        .join(' ');
      return [
        {
          pid,
          address: '0x0000020a180042a0',
          region_base: '0x0000020a18000000',
          region_protect: 'RW',
          context_hex: hexSample,
          context_ascii: asciiSample,
        },
        {
          pid,
          address: '0x00007ff614001840',
          region_base: '0x00007ff614001000',
          region_protect: 'R',
          context_hex: hexSample,
          context_ascii: asciiSample,
        },
      ].slice(0, Math.max(1, Math.min(64, Number(p.max_matches) || 20)));
    }

    case 'route.pending_list':
      return structuredClone(s.pendingRoutes);

    case 'route.resolve_pending': {
      const pid = String(p.pending_id || '');
      const idx = s.pendingRoutes.findIndex((x) => x.id === pid || x.pending_id === pid);
      const entry = idx >= 0 ? s.pendingRoutes.splice(idx, 1)[0] : { id: pid, url: p.url || 'demo://open/share123' };
      if (p.dismiss) {
        s.addJournal('route_dismiss', null, `忽略待选链接 ${entry.url}`);
        return { resolved: true, dismissed: true, url: entry.url };
      }
      const av = s.avatars.find((x) => x.id === p.avatar_id);
      if (p.remember_host_rule && av && entry.url) {
        const [scheme, rest] = entry.url.includes('://') ? entry.url.split('://', 2) : ['https', entry.url];
        const host = (rest.split('/')[0] || '*').split(':')[0] || '*';
        s.routes.push({
          id: uid('route'),
          name: `Auto: ${host} -> ${av.name}`,
          enabled: true,
          priority: 15,
          scheme,
          host_pattern: host === '*' ? '*' : `*${host}*`,
          path_pattern: '*',
          action: 'avatar',
          target_avatar_id: av.id,
          auto_launch: true,
        });
        s.routes.sort((a, b) => (a.priority || 100) - (b.priority || 100));
      }
      s.addJournal('route_resolve', av ? av.id : null, `分发链接 ${entry.url} -> ${av ? av.name : p.avatar_id}`);
      return { resolved: true, dismissed: false, avatar_id: p.avatar_id, url: entry.url, rule_created: Boolean(p.remember_host_rule) };
    }

    case 'pack.export': {
      const av = s.avatars.find((x) => x.id === p.id);
      s.addJournal('pack_export', p.id, `导出法卷「${av ? av.name : p.id}」`, p.out_path || '');
      return {
        format_version: '0.0.2',
        avatar_name: av ? av.name : p.id,
        encrypted: Boolean(p.password),
        out_path: p.out_path,
      };
    }

    case 'pack.import': {
      const created = await executePreview('preset.create', { name: '法卷导入化身', preset: 'bare_chromium' });
      s.addJournal('pack_import', created.id, `导入法卷 ${p.pack_path}`);
      return { avatar: created, extracted_files: 8, has_semantic_cookies: 2 };
    }

    case 'route.list':
      return structuredClone(s.routes);

    case 'route.upsert': {
      const rule = structuredClone(p);
      if (!rule.id) rule.id = uid('route');
      const idx = s.routes.findIndex((r) => r.id === rule.id);
      if (idx >= 0) s.routes[idx] = rule;
      else s.routes.push(rule);
      s.routes.sort((a, b) => (a.priority || 100) - (b.priority || 100));
      return structuredClone(rule);
    }

    case 'route.delete': {
      const idx = s.routes.findIndex((r) => r.id === p.id);
      if (idx >= 0) s.routes.splice(idx, 1);
      return { ok: true };
    }

    case 'route.dispatch': {
      const url = String(p.url || '');
      const [scheme, rest] = url.includes('://') ? url.split('://', 2) : ['https', url];
      const slashIdx = rest.indexOf('/');
      const hostPort = slashIdx >= 0 ? rest.slice(0, slashIdx) : rest;
      const pathStr = slashIdx >= 0 ? rest.slice(slashIdx) : '/';
      const host = hostPort.split(':')[0];
      const matched = s.routes.find(
        (r) =>
          r.enabled &&
          wildcardMatch(r.scheme, scheme) &&
          wildcardMatch(r.host_pattern, host) &&
          wildcardMatch(r.path_pattern, pathStr)
      );
      if (!matched) {
        return { action: 'unmatched', url, hint: '未命中任何路由规则，请添加规则或指定化身。' };
      }
      if (matched.action === 'ask') {
        const pendingId = uid('pend');
        const pendingItem = {
          id: pendingId,
          url,
          matched_rule_name: matched.name,
          created_at: nowIso(),
        };
        s.pendingRoutes.push(pendingItem);
        return {
          action: 'ask_chooser',
          pending_id: pendingId,
          url,
          matched_rule: matched,
          candidates: s.avatars.map((a) => ({ id: a.id, name: a.name, dojo: a.dojo, kernel: a.kernel.kind })),
        };
      }
      return {
        action: s.states.has(matched.target_avatar_id) ? 'opened_in_running_tab' : 'launched_and_opened',
        avatar_id: matched.target_avatar_id,
        url,
        matched_rule: matched.name,
      };
    }

    case 'protocol.status': {
      const scheme = String(p.scheme || '').toLowerCase();
      return structuredClone(s.hkcuSchemes.get(scheme) || { scheme, registered: false, command: null });
    }

    case 'protocol.register': {
      const scheme = String(p.scheme || '').toLowerCase();
      const rec = { scheme, registered: true, command: `"C:\\Avalokite\\avk.exe" dispatch "%1"` };
      s.hkcuSchemes.set(scheme, rec);
      s.addJournal('protocol_register', null, `HKCU 注册自定义协议 ${scheme}://`);
      return structuredClone(rec);
    }

    case 'protocol.unregister': {
      const scheme = String(p.scheme || '').toLowerCase();
      s.hkcuSchemes.set(scheme, { scheme, registered: false, command: null });
      s.addJournal('protocol_unregister', null, `HKCU 注销自定义协议 ${scheme}://`);
      return { ok: true };
    }

    case 'window.arrange': {
      const mode = String(p.mode || 'tile');
      const ids = Array.isArray(p.avatar_ids) && p.avatar_ids.length
        ? p.avatar_ids.filter((id) => s.states.has(id))
        : [...s.states.keys()];
      s.addJournal('window_arrange', ids.length === 1 ? ids[0] : null, `窗口排列 (${mode}): ${ids.length} 个运行中窗口`);
      return { arranged: ids.length, mode };
    }

    // ─── Wave 3: Offline Preferences Surgery ───────────────────────────────
    case 'prefs.get': {
      const aid = p.avatar_id || p.id;
      const av = s.avatars.find((x) => x.id === aid);
      if (!av) throw new Error(`Avatar not found: ${aid}`);
      const existing = s.prefsByAvatar.get(aid) || {
        exists: false,
        prefs_path: `${av.home?.data_dir || `C:\\Avalokite\\avatars\\${aid}`}\\Default\\Preferences`,
        homepage: null,
        download_dir: av.home?.downloads_dir || null,
        spellcheck_enabled: null,
        do_not_track: null,
        accept_languages: av.identity?.accept_language || null,
        autofill_enabled: null,
        password_manager_enabled: null,
        translate_enabled: null,
        custom_paths: {},
      };
      if (p.dot_path && String(p.dot_path).trim()) {
        const dp = String(p.dot_path).trim();
        const found = Object.prototype.hasOwnProperty.call(existing.custom_paths || {}, dp);
        return {
          avatar_id: aid,
          dot_path: dp,
          exists: found,
          value: found ? existing.custom_paths[dp] : null,
        };
      }
      return structuredClone(existing);
    }

    case 'prefs.set': {
      const aid = p.avatar_id || p.id;
      const av = s.avatars.find((x) => x.id === aid);
      if (!av) throw new Error(`Avatar not found: ${aid}`);
      const patch = p.patch || p;
      const prev = s.prefsByAvatar.get(aid) || {
        exists: false,
        prefs_path: `${av.home?.data_dir || `C:\\Avalokite\\avatars\\${aid}`}\\Default\\Preferences`,
        homepage: null,
        download_dir: av.home?.downloads_dir || null,
        spellcheck_enabled: null,
        do_not_track: null,
        accept_languages: null,
        autofill_enabled: null,
        password_manager_enabled: null,
        translate_enabled: null,
        custom_paths: {},
      };
      const next = {
        ...prev,
        exists: true,
        homepage: patch.homepage !== undefined ? patch.homepage : prev.homepage,
        download_dir: patch.download_dir !== undefined ? patch.download_dir : prev.download_dir,
        spellcheck_enabled: patch.spellcheck_enabled !== undefined ? patch.spellcheck_enabled : prev.spellcheck_enabled,
        do_not_track: patch.do_not_track !== undefined ? patch.do_not_track : prev.do_not_track,
        accept_languages: patch.accept_languages !== undefined ? patch.accept_languages : prev.accept_languages,
        autofill_enabled: patch.autofill_enabled !== undefined ? patch.autofill_enabled : prev.autofill_enabled,
        password_manager_enabled: patch.password_manager_enabled !== undefined ? patch.password_manager_enabled : prev.password_manager_enabled,
        translate_enabled: patch.translate_enabled !== undefined ? patch.translate_enabled : prev.translate_enabled,
        custom_paths: { ...(prev.custom_paths || {}), ...(patch.custom_paths || {}) },
      };
      s.prefsByAvatar.set(aid, next);
      s.addJournal('prefs_set', aid, `离线修改化身「${av.name}」浏览器偏好设置`, next.prefs_path);
      return structuredClone(next);
    }

    // ─── Wave 3: Physical Home Deconstruction & Selective Slice Transplant ─
    case 'home.deconstruct': {
      const aid = p.avatar_id || p.id;
      const srcAv = aid ? s.avatars.find((x) => x.id === aid) : null;
      const sourceDir = (p.source_dir && String(p.source_dir).trim())
        || (srcAv && srcAv.home?.data_dir)
        || '';
      if (!sourceDir) throw new Error('either avatar_id or source_dir must be provided');
      const isGecko = sourceDir.toLowerCase().includes('firefox') || srcAv?.kernel?.kind === 'gecko';
      const isChromeSys = sourceDir.toLowerCase().includes('chrome') || sourceDir.toLowerCase().includes('edge');
      const slices = isGecko
        ? [
            { kind: 'bookmarks', exists: true, rel_path: 'places.sqlite', file_count: 1, total_bytes: 5242880, portable: true, note: 'Gecko places.sqlite (bookmarks and history database)' },
            { kind: 'preferences', exists: true, rel_path: 'prefs.js, user.js', file_count: 2, total_bytes: 18432, portable: true, note: 'Gecko prefs.js / user.js preferences' },
            { kind: 'extensions', exists: true, rel_path: 'extensions', file_count: 4, total_bytes: 2097152, portable: true, note: 'Gecko extensions directory' },
            { kind: 'local_storage', exists: true, rel_path: 'storage', file_count: 18, total_bytes: 3145728, portable: true, note: 'Gecko site storage / LocalStorage' },
            { kind: 'indexed_db', exists: true, rel_path: 'storage/default', file_count: 12, total_bytes: 6291456, portable: true, note: 'Gecko IndexedDB / origin storage directory' },
            { kind: 'cache', exists: true, rel_path: 'cache2', file_count: 140, total_bytes: 44040192, portable: false, note: 'Volatile Gecko HTTP cache (optional; regenerated automatically)' },
            { kind: 'history', exists: true, rel_path: 'places.sqlite', file_count: 1, total_bytes: 5242880, portable: true, note: 'Gecko places.sqlite (shared bookmarks and browsing history)' },
            { kind: 'cookies_db', exists: true, rel_path: 'cookies.sqlite', file_count: 1, total_bytes: 524288, portable: true, note: 'Gecko cookies.sqlite (unlike Chrome 127+ ABE, Gecko cookies are unencrypted SQLite)' },
          ]
        : [
            { kind: 'bookmarks', exists: true, rel_path: 'Default/Bookmarks', file_count: 1, total_bytes: 28672, portable: true, note: 'Chromium JSON bookmarks store' },
            { kind: 'preferences', exists: true, rel_path: 'Default/Preferences', file_count: 1, total_bytes: 94208, portable: true, note: 'Chromium JSON preferences' },
            { kind: 'extensions', exists: true, rel_path: 'Default/Extensions', file_count: 34, total_bytes: 14680064, portable: true, note: 'Installed Chromium extensions directory' },
            { kind: 'local_storage', exists: true, rel_path: 'Default/Local Storage', file_count: 9, total_bytes: 1572864, portable: true, note: 'Chromium Local Storage (LevelDB; transient LOCK skipped on transplant)' },
            { kind: 'indexed_db', exists: true, rel_path: 'Default/IndexedDB', file_count: 16, total_bytes: 8388608, portable: true, note: 'Chromium IndexedDB storage (transient LOCK skipped on transplant)' },
            { kind: 'cache', exists: true, rel_path: 'Default/Cache', file_count: 280, total_bytes: 67108864, portable: false, note: 'Volatile HTTP disk cache (optional; regenerated automatically)' },
            { kind: 'history', exists: true, rel_path: 'Default/History', file_count: 1, total_bytes: 4194304, portable: true, note: 'Chromium History SQLite database' },
            {
              kind: 'cookies_db',
              exists: true,
              rel_path: 'Default/Network/Cookies',
              file_count: 1,
              total_bytes: 655360,
              portable: false,
              note: isChromeSys
                ? 'WARNING: Chrome 127+ App-Bound Encryption (ABE) key detected in Local State; raw Cookies DB is bound to the original browser binary/OS context and is NOT portable. Prefer CDP semantic cookie snapshot/export.'
                : 'WARNING: Chrome 127+ App-Bound Encryption (ABE) and DPAPI bind raw Chromium Cookies DB to the original browser/user context; prefer CDP semantic cookie export for reliable portability.',
            },
          ];
      const total_bytes = slices.reduce((acc, sl) => acc + sl.total_bytes, 0);
      return {
        source_dir: sourceDir,
        engine_guess: isGecko ? 'gecko' : 'chromium',
        total_bytes,
        slices,
      };
    }

    case 'home.transplant': {
      const targetAv = s.avatars.find((x) => x.id === p.target_avatar_id);
      if (!targetAv) throw new Error(`Target avatar not found: ${p.target_avatar_id}`);
      const slices = Array.isArray(p.slices) ? p.slices : [];
      if (!slices.length) throw new Error('slices must contain at least one HomeSliceKind');
      const srcAv = p.source_avatar_id ? s.avatars.find((x) => x.id === p.source_avatar_id) : null;
      const source_dir = (p.source_dir && String(p.source_dir).trim()) || srcAv?.home?.data_dir || '';
      if (!source_dir) throw new Error('either source_avatar_id or source_dir must be provided');
      const runningTarget = s.states.has(targetAv.id);
      if (runningTarget && !p.force) {
        throw new Error(`target avatar '${targetAv.id}' is currently running; stop it before transplanting home slices (or pass force=true)`);
      }
      const deconstructed = await executePreview('home.deconstruct', {
        avatar_id: p.source_avatar_id,
        source_dir: p.source_dir,
      });
      const sliceMap = new Map(deconstructed.slices.map((sl) => [sl.kind, sl]));
      const copied_slices = [];
      const skipped_slices = [];
      let files_copied = 0;
      let bytes_copied = 0;
      for (const kind of slices) {
        const info = sliceMap.get(kind);
        if (info && info.exists) {
          copied_slices.push(kind);
          files_copied += info.file_count;
          bytes_copied += info.total_bytes;
        } else {
          skipped_slices.push(kind);
        }
      }
      s.addJournal('home_transplant', targetAv.id, `物理切片移植至「${targetAv.name}」(copied=${copied_slices.length}, files=${files_copied})`, source_dir);
      return {
        source_dir,
        target_dir: targetAv.home?.data_dir || '',
        copied_slices,
        skipped_slices,
        files_copied,
        bytes_copied,
        ...(runningTarget ? { warning: `target avatar '${targetAv.id}' is running; browser may hold locks or overwrite transplanted slices on exit` } : {}),
      };
    }

    // ─── Wave 3: Batch Avatar Operations ─────────────────────────────────
    case 'avatar.batch_clone': {
      const srcId = p.source_avatar_id || p.id;
      const src = s.avatars.find((x) => x.id === srcId);
      if (!src) throw new Error(`Avatar not found: ${srcId}`);
      const count = Math.max(1, Math.min(20, Number(p.count) || 1));
      const prefix = String(p.name_prefix || '').trim() || `${src.name} - 副本`;
      const created = [];
      for (let i = 1; i <= count; i++) {
        const name = `${prefix}-${String(i).padStart(2, '0')}`;
        const copy = await executePreview('avatar.clone', {
          id: srcId,
          name,
          copy_home_files: p.copy_data !== false,
        });
        created.push(copy);
      }
      s.addJournal('batch_clone', srcId, `批量克隆 ${count} 具化身 ← 「${src.name}」`, `copy_data=${p.copy_data !== false}`);
      return created;
    }

    case 'avatar.batch_launch': {
      const ids = Array.isArray(p.avatar_ids) ? p.avatar_ids : [];
      const results = [];
      let succeeded = 0;
      let failed = 0;
      for (const id of ids) {
        try {
          const st = await executePreview('avatar.launch', { id });
          succeeded += 1;
          results.push({ id, ok: true, pid: st.pid, cdp_port: st.cdp_port, local_proxy_port: st.local_proxy_port });
        } catch (err) {
          failed += 1;
          results.push({ id, ok: false, error: err.message });
        }
      }
      return { results, total: ids.length, succeeded, failed };
    }

    case 'avatar.batch_stop': {
      const ids = Array.isArray(p.avatar_ids) ? p.avatar_ids : [];
      const results = [];
      let succeeded = 0;
      let failed = 0;
      for (const id of ids) {
        try {
          const res = await executePreview('avatar.stop', { id });
          succeeded += 1;
          results.push({ id, ok: true, ephemeral_recycled: Boolean(res.ephemeral_recycled) });
        } catch (err) {
          failed += 1;
          results.push({ id, ok: false, error: err.message });
        }
      }
      return { results, total: ids.length, succeeded, failed };
    }

    case 'avatar.batch_apply_library': {
      const ids = Array.isArray(p.avatar_ids) ? p.avatar_ids : [];
      const results = [];
      let succeeded = 0;
      let failed = 0;
      for (const id of ids) {
        try {
          const saved = await executePreview('library.apply', { avatar_id: id, template_id: p.template_id });
          succeeded += 1;
          results.push({ id, ok: true, name: saved.name });
        } catch (err) {
          failed += 1;
          results.push({ id, ok: false, error: err.message });
        }
      }
      return { template_id: p.template_id, results, total: ids.length, succeeded, failed };
    }

    // ─── Wave 3 + MT134: CacheStorage, IndexedDB, Clear Browsing Data, Archive Ext ─
    case 'storage.cache_list': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      return structuredClone(s.cacheStorageByAvatar.get(aid) || []);
    }

    case 'storage.cache_put': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const cache_name = String(p.cache_name || '').trim();
      const url = String(p.url || '').trim();
      if (!cache_name || !url) throw new Error('cache_name and url are required');
      const status = Number(p.status) || 200;
      const content_type = String(p.content_type || 'text/plain; charset=utf-8').trim() || 'text/plain; charset=utf-8';
      const body = String(p.body ?? '');
      const origin = (() => {
        try { return new URL(url).origin; } catch { return 'https://example.org'; }
      })();
      const list = s.cacheStorageByAvatar.get(aid) || [];
      let bucket = list.find((c) => c.cache_name === cache_name);
      if (!bucket) {
        bucket = {
          cache_id: `${origin}|${cache_name}`,
          cache_name,
          security_origin: origin,
          entry_count: 0,
          entries: [],
        };
        list.unshift(bucket);
      }
      const entry = {
        url,
        method: 'GET',
        status,
        status_text: status === 200 ? 'OK' : String(status),
        response_type: 'basic',
        content_type,
        response_time: Date.now() / 1000,
      };
      const idx = bucket.entries.findIndex((e) => e.url === url);
      if (idx >= 0) bucket.entries[idx] = entry;
      else bucket.entries.unshift(entry);
      bucket.entry_count = bucket.entries.length;
      s.cacheStorageByAvatar.set(aid, list);
      s.addJournal('cache_put', aid, `写入 CacheStorage [${cache_name}] ${url}`);
      return {
        ok: true,
        verified: true,
        cache_name,
        url,
        status,
        content_type,
        body_bytes: new TextEncoder().encode(body).length,
        origin,
      };
    }

    case 'storage.cache_delete': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const cache_name = String(p.cache_name || '');
      const url = String(p.url || '');
      const list = s.cacheStorageByAvatar.get(aid) || [];
      let deleted = false;
      for (const bucket of list) {
        if (bucket.cache_name === cache_name) {
          const before = bucket.entries.length;
          bucket.entries = bucket.entries.filter((e) => e.url !== url);
          bucket.entry_count = bucket.entries.length;
          if (bucket.entries.length < before) deleted = true;
        }
      }
      s.cacheStorageByAvatar.set(aid, list);
      return { deleted, cache_name, url };
    }

    case 'storage.indexeddb_list': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      return structuredClone(s.indexedDbByAvatar.get(aid) || []);
    }

    case 'storage.clear_browsing_data': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const clear_cookies = Boolean(p.clear_cookies);
      const clear_cache = Boolean(p.clear_cache);
      const clear_storage = Boolean(p.clear_storage);
      if (clear_cookies) s.cookiesByAvatar.set(aid, []);
      if (clear_cache) s.cacheStorageByAvatar.set(aid, []);
      if (clear_storage) {
        const cur = s.storageByAvatar.get(aid) || { origin: 'https://example.org', local_storage: {}, session_storage: {} };
        s.storageByAvatar.set(aid, { ...cur, local_storage: {}, session_storage: {} });
        s.indexedDbByAvatar.set(aid, []);
      }
      s.addJournal('clear_browsing_data', aid, `分项清理浏览数据 (cookies=${clear_cookies}, cache=${clear_cache}, storage=${clear_storage})`, p.origin || '');
      return {
        ok: true,
        avatar_id: aid,
        clear_cookies,
        clear_cache,
        clear_storage,
        origin: p.origin || null,
      };
    }

    case 'extension.install_archive': {
      const aid = p.avatar_id || p.id;
      const av = s.avatars.find((x) => x.id === aid);
      if (!av) throw new Error(`Avatar not found: ${aid}`);
      const archive_path = String(p.archive_path || '').trim();
      if (!archive_path) throw new Error('archive_path is required');
      const leaf = archive_path.split(/[\\/]/).filter(Boolean).pop() || 'extension.crx';
      const stem = leaf.replace(/\.(crx|zip)$/i, '') || 'unpacked-ext';
      const unpackedDir = `${av.home?.data_dir || `C:\\Avalokite\\avatars\\${aid}`}\\extensions\\${stem}`;
      if (!av.extensions) av.extensions = { extension_dirs: [], preload_scripts: [] };
      if (!av.extensions.extension_dirs.includes(unpackedDir)) {
        av.extensions.extension_dirs.push(unpackedDir);
      }
      const extInfo = {
        dir: unpackedDir,
        name: stem,
        version: '1.0.0',
        description: `Installed from ${leaf} (Preview).`,
        manifest_version: 3,
        permissions: ['storage', 'activeTab'],
        valid: true,
        error: null,
      };
      const extList = s.extensionsByAvatar.get(aid) || [];
      if (!extList.some((x) => x.dir === unpackedDir)) extList.unshift(extInfo);
      s.extensionsByAvatar.set(aid, extList);
      s.addJournal('extension_install', aid, `安装扩展包「${stem}」`, archive_path);
      return {
        extension: structuredClone(extInfo),
        extension_dirs: [...av.extensions.extension_dirs],
      };
    }

    // ─── Wave 3: HAR 1.2 & Page Super-Controls ───────────────────────────
    case 'network.export_har': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const tabs = s.tabsByAvatar.get(aid) || [];
      const activeUrl = tabs[0]?.url || 'https://example.org/';
      const activeTitle = tabs[0]?.title || 'Example Domain';
      const traffic = s.trafficByAvatar.get(aid) || [];
      const entries = (traffic.length ? traffic : [{ timestamp: nowIso(), method: 'GET', target: activeUrl, status: '200 OK' }]).map((tr) => ({
        pageref: 'page_1',
        startedDateTime: tr.timestamp || nowIso(),
        time: 42.5,
        request: {
          method: tr.method || 'GET',
          url: String(tr.target || activeUrl).startsWith('http') ? tr.target : `https://${tr.target}`,
          httpVersion: 'HTTP/1.1',
          cookies: [],
          headers: [],
          queryString: [],
          headersSize: -1,
          bodySize: 0,
        },
        response: {
          status: parseInt(String(tr.status || '200'), 10) || 200,
          statusText: String(tr.status || 'OK'),
          httpVersion: 'HTTP/1.1',
          cookies: [],
          headers: [{ name: 'content-type', value: 'text/html; charset=utf-8' }],
          content: { size: 1256, mimeType: 'text/html' },
          redirectURL: '',
          headersSize: -1,
          bodySize: 1256,
        },
        cache: {},
        timings: { dns: 4, connect: 8, ssl: -1, send: 1, wait: 22, receive: 7.5 },
      }));
      return {
        log: {
          version: '1.2',
          creator: { name: 'Avalokite', version: '0.0.2' },
          pages: [
            {
              startedDateTime: nowIso(),
              id: 'page_1',
              title: activeTitle,
              pageTimings: { onContentLoad: 120, onLoad: 245 },
            },
          ],
          entries,
        },
      };
    }

    case 'page.pdf': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const minimalPdf = '%PDF-1.4\n1 0 obj<< /Type /Catalog /Pages 2 0 R >>endobj\n2 0 obj<< /Type /Pages /Kids [3 0 R] /Count 1 >>endobj\n3 0 obj<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>endobj\ntrailer<< /Root 1 0 R >>\n%%EOF\n';
      const bytes = new TextEncoder().encode(minimalPdf);
      let bin = '';
      for (const b of bytes) bin += String.fromCharCode(b);
      return { pdf_base64: btoa(bin), byte_len: bytes.length };
    }

    case 'page.wait_for': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const waitUntil = p.wait_until ? String(p.wait_until).trim().toLowerCase() : '';
      const validWaitUntil = new Set(['domcontentloaded', 'load', 'networkidle', 'networkalmostidle', 'settled']);
      if (waitUntil && !validWaitUntil.has(waitUntil)) {
        throw new Error(`Unsupported wait_until: ${waitUntil}`);
      }
      const hasCond = Boolean(
        waitUntil ||
        (p.selector && String(p.selector).trim()) ||
        (p.text && String(p.text).length) ||
        (p.url_contains && String(p.url_contains).trim()) ||
        (p.wait_script && String(p.wait_script).trim())
      );
      if (!hasCond) throw new Error('wait_for requires at least one of wait_until, selector, text, url_contains, or wait_script');
      const tabs = s.tabsByAvatar.get(aid) || [];
      if (s.recordingState.active && (!s.recordingState.avatar_id || s.recordingState.avatar_id === aid)) {
        s.recordingState.steps.push({ command: 'page.wait_for', params: structuredClone(p), note: waitUntil || p.selector || p.text || 'wait', recorded_at: nowIso() });
      }
      return {
        matched: true,
        wait_until: waitUntil || null,
        elapsed_ms: waitUntil ? 48 : 36,
        url: tabs[0]?.url || 'https://example.org/',
        title: tabs[0]?.title || 'Example Domain',
      };
    }

    // ─── Wave 4: AI Extraction, WebMCP, Offline Mirror, Time-Freeze, Dialog, Visual Diff ─
    case 'page.markdown': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const tabs = s.tabsByAvatar.get(aid) || [];
      const active = tabs[0] || { url: 'https://example.org/', title: 'Example Domain' };
      const modeRaw = String(p.strip_mode || 'clutter').trim().toLowerCase();
      const strip_mode = modeRaw === 'none' || modeRaw === 'shell' ? modeRaw : 'clutter';
      const maxBytes = Math.max(512, Math.min(524288, Number(p.max_bytes) || 65536));
      const preferNeg = Boolean(p.prefer_content_negotiation) && !p.selector;
      const source = preferNeg ? 'content_negotiation' : 'dom';
      const altUrl = `${active.url.replace(/\/$/, '')}/index.md`;
      let md = [
        `# ${active.title || 'Example Domain'}`,
        '',
        `Source: ${active.url}`,
        '',
        preferNeg
          ? 'Negotiated via HTTP `Accept: text/markdown, text/x-markdown;q=0.9` content negotiation (Preview).'
          : 'This domain is established for illustrative examples and deterministic agent extraction.',
        '',
        '## Key Capabilities',
        '',
        '- Non-mutating Shadow DOM & `<slot>` traversal',
        `- Active strip mode: \`${strip_mode}\`${p.selector ? ` (root: \`${p.selector}\`)` : ''}`,
        `- Same-origin iframes included: \`${Boolean(p.include_frames)}\``,
      ].join('\n');
      if (strip_mode === 'none') {
        md += '\n\n> [header/nav/footer retained in raw mode]\n';
      }
      let truncated = false;
      const enc = new TextEncoder();
      if (enc.encode(md).length > maxBytes) {
        md = md.slice(0, Math.max(0, maxBytes - 14)) + '\n\n[truncated]';
        truncated = true;
      }
      if (s.recordingState.active && (!s.recordingState.avatar_id || s.recordingState.avatar_id === aid)) {
        s.recordingState.steps.push({ command: 'page.markdown', params: structuredClone(p), note: `markdown (${strip_mode})`, recorded_at: nowIso() });
      }
      return {
        url: active.url,
        title: active.title || 'Example Domain',
        http_status: 200,
        strip_mode,
        source,
        truncated,
        byte_len: enc.encode(md).length,
        alternate_markdown_url: preferNeg ? altUrl : null,
        markdown: md,
      };
    }

    // ─── Wave 5 Route-A: AXTree, PageState, FastFetch, EasyList, RateLimit, WebDriver BiDi ─
    case 'page.state': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const tabs = s.tabsByAvatar.get(aid) || [];
      const active = tabs[0] || { url: 'https://example.org/', title: 'Example Domain' };
      const u = String(active.url || '');
      const http_status = u.includes('404') ? 404 : u.includes('500') ? 500 : 200;
      return {
        avatar_id: aid,
        url: active.url,
        title: active.title || 'Example Domain',
        http_status,
        ready_state: 'complete',
      };
    }

    case 'page.semantic_tree': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const tabs = s.tabsByAvatar.get(aid) || [];
      const active = tabs[0] || { url: 'https://example.org/', title: 'Example Domain' };
      const includeUrls = p.include_urls !== false;
      const maxBytes = Math.max(512, Math.min(262144, Number(p.max_bytes) || 16384));
      const interactive_refs = [
        { ref_id: 'ax1', role: 'link', name: 'Avalokite Docs', backend_dom_node_id: 101, value: null, url: includeUrls ? 'https://example.org/docs' : null },
        { ref_id: 'ax2', role: 'textbox', name: 'Search query', backend_dom_node_id: 104, value: '', url: null },
        { ref_id: 'ax3', role: 'button', name: 'Submit Search', backend_dom_node_id: 105, value: null, url: null },
        { ref_id: 'ax4', role: 'link', name: 'More information...', backend_dom_node_id: 108, value: null, url: includeUrls ? 'https://www.iana.org/domains/example' : null },
        { ref_id: 'ax5', role: 'checkbox', name: 'Remember preferences', backend_dom_node_id: 112, value: 'false', url: null },
      ];
      const u1 = includeUrls ? ' (https://example.org/docs)' : '';
      const u4 = includeUrls ? ' (https://www.iana.org/domains/example)' : '';
      let tree = [
        `RootWebArea "${active.title || 'Example Domain'}"${includeUrls ? ` [url=${active.url}]` : ''}`,
        '  banner',
        `    [i ax1] link "Avalokite Docs"${u1}`,
        '  main',
        `    heading[1] "${active.title || 'Example Domain'}"`,
        '    StaticText "Illustrative clean-room AXTree semantic snapshot with pruned layout wrappers."',
        '    [i ax2] textbox "Search query" value=""',
        '    [i ax3] button "Submit Search"',
        `    [i ax4] link "More information..."${u4}`,
        '  contentinfo',
        '    [i ax5] checkbox "Remember preferences" checked=false',
      ].join('\n');
      const enc = new TextEncoder();
      let truncated = false;
      let dropped_nodes = 6;
      if (enc.encode(tree).length > maxBytes) {
        tree = tree.slice(0, Math.max(0, maxBytes - 28)) + '\n[+4 more nodes truncated]';
        truncated = true;
        dropped_nodes += 4;
      }
      return {
        url: active.url,
        title: active.title || 'Example Domain',
        http_status: 200,
        node_count: 11,
        interactive_count: interactive_refs.length,
        dropped_nodes,
        truncated,
        byte_len: enc.encode(tree).length,
        tree,
        interactive_refs,
      };
    }

    case 'fast.fetch': {
      const rawUrl = String(p.url || '').trim();
      if (!rawUrl || !/^https?:\/\//i.test(rawUrl)) {
        throw new Error('fast.fetch requires a valid http:// or https:// URL');
      }
      let parsedUrl;
      try {
        parsedUrl = new URL(rawUrl);
      } catch {
        throw new Error(`Invalid URL: ${rawUrl}`);
      }
      const host = parsedUrl.hostname.toLowerCase();
      const blockPrivate = p.block_private_networks !== false;
      if (
        blockPrivate &&
        (host === 'localhost' ||
          host === '127.0.0.1' ||
          host === '::1' ||
          host.startsWith('10.') ||
          host.startsWith('192.168.') ||
          host.startsWith('169.254.'))
      ) {
        throw new Error(`SSRF guard blocked private/loopback target: ${host}`);
      }
      if (p.easylist_enabled && /(doubleclick\.net|googletagmanager\.com|google-analytics\.com|^ads\.)/i.test(host)) {
        throw new Error(`EasyList filter blocked URL: ${rawUrl}`);
      }
      const modeRaw = String(p.mode || 'markdown').trim().toLowerCase();
      const mode = ['markdown', 'structured', 'html', 'raw'].includes(modeRaw) ? modeRaw : 'markdown';
      const stripRaw = String(p.strip_mode || 'clutter').trim().toLowerCase();
      const strip_mode = ['clutter', 'shell', 'none'].includes(stripRaw) ? stripRaw : 'clutter';
      const preferMd = p.prefer_markdown !== false;
      const maxBytes = Math.max(512, Math.min(524288, Number(p.max_bytes) || 65536));
      const rateLimitMs = Math.max(0, Number(p.rate_limit_ms) || 0);
      const sessionId = String(p.session_id || '').trim();
      let cookies_stored = 0;
      if (sessionId) {
        const prev = s.fastSessions.get(sessionId);
        const nextCount = (prev?.cookie_count || 0) + 1;
        s.fastSessions.set(sessionId, {
          session_id: sessionId,
          cookie_count: nextCount,
          updated_at: nowIso(),
        });
        cookies_stored = 1;
      }
      const status = rawUrl.includes('404') ? 404 : rawUrl.includes('500') ? 500 : 200;
      const title = `${host} · Fast Fetch Preview`;
      const source =
        mode === 'raw'
          ? 'raw'
          : mode === 'markdown' && preferMd
            ? (rawUrl.includes('alt') || rawUrl.includes('blog') ? 'alternate_link' : 'content_negotiation')
            : 'html_dom';
      const cleanBase = rawUrl.replace(/\/$/, '');
      const link_headers = [
        { uri: `${cleanBase}/index.md`, rel: 'alternate', type: 'text/markdown', title: 'Markdown representation' },
        { uri: rawUrl, rel: 'canonical' },
      ];
      const enc = new TextEncoder();
      let truncated = false;
      let outText = '';
      let structured_data = null;

      if (mode === 'markdown') {
        outText = [
          `# ${title}`,
          '',
          `URL: ${rawUrl}`,
          `Engine: Pure-Rust Fast Fetch (zero browser processes)`,
          '',
          `- Extraction source: \`${source}\``,
          `- Strip mode: \`${strip_mode}\``,
          `- SSRF private guard: \`${blockPrivate}\``,
          `- EasyList filter: \`${Boolean(p.easylist_enabled)}\``,
          sessionId ? `- CookieJar session: \`${sessionId}\` (${cookies_stored} cookie stored)` : '- CookieJar session: stateless',
        ].join('\n');
      } else if (mode === 'structured') {
        structured_data = {
          url: rawUrl,
          title,
          lang: 'en',
          json_ld: [{ '@context': 'https://schema.org', '@type': 'WebPage', name: title, url: rawUrl }],
          open_graph: { 'og:title': title, 'og:url': rawUrl, 'og:type': 'website' },
          twitter_card: { 'twitter:card': 'summary', 'twitter:title': title },
          meta: { description: 'Pure-Rust zero-render structured extraction preview.' },
          links: { canonical: rawUrl },
          link_headers,
        };
        outText = JSON.stringify(structured_data, null, 2);
      } else if (mode === 'html') {
        outText = `<!DOCTYPE html><html lang="en"><head><title>${title}</title></head><body><main><h1>${title}</h1><p>Zero-render HTML fetched from ${rawUrl}</p></main></body></html>`;
      } else {
        outText = `HTTP/1.1 ${status} OK\nContent-Type: text/html; charset=utf-8\nLink: <${cleanBase}/index.md>; rel="alternate"; type="text/markdown"\n\n<!DOCTYPE html><title>${title}</title>`;
      }

      if (mode !== 'structured' && enc.encode(outText).length > maxBytes) {
        outText = outText.slice(0, Math.max(0, maxBytes - 14)) + '\n\n[truncated]';
        truncated = true;
      }
      s.addJournal('fast_fetch', null, `零渲染极速抓取 ${host} (${status}, ${mode})`, rawUrl);
      return {
        url: rawUrl,
        final_url: rawUrl,
        status,
        content_type: source === 'content_negotiation' ? 'text/markdown; charset=utf-8' : 'text/html; charset=utf-8',
        source,
        title,
        lang: 'en',
        byte_len: enc.encode(outText).length,
        truncated,
        elapsed_ms: rateLimitMs > 0 ? Math.min(240, 16 + Math.round(rateLimitMs * 0.1)) : 12,
        link_headers,
        cookies_stored,
        ...(mode === 'markdown' ? { markdown: outText } : {}),
        ...(mode === 'structured' ? { structured_data } : {}),
        ...(mode === 'html' || mode === 'raw' ? { body: outText } : {}),
      };
    }

    case 'fast.session_list': {
      const sessions = [...s.fastSessions.values()].map((item) => structuredClone(item));
      return { sessions, count: sessions.length };
    }

    case 'fast.session_clear': {
      const sid = String(p.session_id || '').trim();
      let cleared = 0;
      if (sid) {
        if (s.fastSessions.delete(sid)) cleared = 1;
      } else {
        cleared = s.fastSessions.size;
        s.fastSessions.clear();
      }
      return { ok: true, session_id: sid || null, cleared };
    }

    case 'proxy.set_easylist': {
      const aid = p.avatar_id || p.id;
      const av = s.avatars.find((x) => x.id === aid);
      if (!av) throw new Error(`Avatar not found: ${aid}`);
      const enabled = Boolean(p.enabled);
      const rules = Array.isArray(p.rules)
        ? p.rules.map((x) => String(x).trim()).filter(Boolean)
        : (av.network.easylist_rules || []);
      const useBuiltin = p.use_builtin_trackers != null ? Boolean(p.use_builtin_trackers) : (s.easylistBuiltinByAvatar.get(aid) ?? true);
      av.network.easylist_enabled = enabled;
      av.network.easylist_rules = rules;
      s.easylistBuiltinByAvatar.set(aid, useBuiltin);
      if (enabled || rules.length > 0) av.network.use_local_proxy = true;
      s.addJournal('proxy_easylist', aid, `更新 EasyList 过滤 (enabled=${enabled}, rules=${rules.length}, builtin=${useBuiltin})`);
      return {
        ok: true,
        avatar_id: aid,
        enabled,
        rule_count: rules.length,
        use_builtin_trackers: useBuiltin,
        live_applied: s.states.has(aid),
      };
    }

    case 'proxy.set_rate_limit': {
      const aid = p.avatar_id || p.id;
      const av = s.avatars.find((x) => x.id === aid);
      if (!av) throw new Error(`Avatar not found: ${aid}`);
      const host_rate_limit_ms = Math.max(0, Math.trunc(Number(p.host_rate_limit_ms) || 0));
      const host_rate_limit_burst = Math.max(0, Math.min(64, Math.trunc(Number(p.host_rate_limit_burst) || 0)));
      av.network.host_rate_limit_ms = host_rate_limit_ms;
      av.network.host_rate_limit_burst = host_rate_limit_burst;
      if (host_rate_limit_ms > 0) av.network.use_local_proxy = true;
      s.addJournal('proxy_rate_limit', aid, `更新单域限速 (${host_rate_limit_ms} ms, burst=${host_rate_limit_burst || 1})`);
      return {
        ok: true,
        avatar_id: aid,
        host_rate_limit_ms,
        host_rate_limit_burst: host_rate_limit_burst || 1,
        live_applied: s.states.has(aid),
      };
    }

    case 'bidi.status': {
      const aid = p.avatar_id || p.id;
      const av = s.avatars.find((x) => x.id === aid);
      if (!av) throw new Error(`Avatar not found: ${aid}`);
      const st = s.states.get(aid);
      const isGecko = av.kernel?.kind === 'gecko';
      return {
        avatar_id: aid,
        kernel_kind: av.kernel?.kind || 'chromium',
        protocol: isGecko ? 'webdriver_bidi' : 'cdp',
        available: isGecko,
        connected: Boolean(isGecko && st?.running),
        endpoint: isGecko && st?.running ? `ws://127.0.0.1:${st.cdp_port || 19333}/session` : null,
        session_id: isGecko && st?.running ? `bidi-${aid}` : null,
        browser_name: isGecko ? 'firefox' : 'chromium',
        browser_version: isGecko ? '132.0' : '131.0',
        capabilities: isGecko
          ? { webSocketUrl: true, browsingContext: true, script: true, storage: true, network: true }
          : { webSocketUrl: false },
        note: isGecko
          ? 'Native W3C WebDriver BiDi channel ready (zero geckodriver).'
          : 'Current avatar uses Chromium CDP; launch a Gecko/Firefox avatar for native WebDriver BiDi.',
      };
    }

    case 'bidi.raw': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const method = String(p.method || '').trim();
      if (!method) throw new Error('BiDi method must not be empty');
      const tabs = s.tabsByAvatar.get(aid) || [];
      if (method === 'session.status') {
        return {
          type: 'success',
          method,
          result: { ready: true, message: 'WebDriver BiDi preview session ready' },
        };
      }
      if (method === 'browsingContext.getTree') {
        return {
          type: 'success',
          method,
          result: {
            contexts: tabs.map((tb) => ({
              context: tb.id,
              url: tb.url,
              parent: null,
              children: [],
            })),
          },
        };
      }
      return {
        type: 'success',
        method,
        params: p.params || {},
        result: { simulated: true, avatar_id: aid, method },
      };
    }

    case 'page.structured_data': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const tabs = s.tabsByAvatar.get(aid) || [];
      const active = tabs[0] || { url: 'https://example.org/', title: 'Example Domain' };
      return {
        url: active.url,
        title: active.title || 'Example Domain',
        lang: 'en',
        json_ld: [
          { '@context': 'https://schema.org', '@type': 'WebPage', name: active.title || 'Example Domain', url: active.url },
        ],
        microdata: [],
        open_graph: {
          'og:type': 'website',
          'og:title': active.title || 'Example Domain',
          'og:url': active.url,
        },
        twitter_card: {
          'twitter:card': 'summary',
          'twitter:title': active.title || 'Example Domain',
        },
        meta: {
          viewport: 'width=device-width, initial-scale=1',
          description: 'Avalokite clean-room structured data extraction preview.',
        },
        links: { canonical: active.url },
        alternates: [],
      };
    }

    case 'page.mirror_capture': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const av = s.avatars.find((x) => x.id === aid);
      const tabs = s.tabsByAvatar.get(aid) || [];
      const active = tabs[0] || { url: 'https://example.org/', title: 'Example Domain' };
      const out_dir = String(p.out_dir || '').trim() || `${av?.home?.data_dir || `C:\\Avalokite\\avatars\\${aid}`}\\mirrors\\mirror-${Date.now()}`;
      const max_assets = Math.max(1, Math.min(300, Number(p.max_assets) || 80));
      const assets = [
        {
          url: `${active.url.replace(/\/$/, '')}/styles/main.css`,
          local_path: `${out_dir}\\assets\\0001_main.css`,
          mime_type: 'text/css',
          size_bytes: 18420,
          sha256: '4b227777d4dd1fc61c6f884f48641d02b4d121d3fd328cb08b5531fcacdabf8a',
          magic_ok: true,
          magic_note: 'ok',
        },
        {
          url: `${active.url.replace(/\/$/, '')}/assets/app.js`,
          local_path: `${out_dir}\\assets\\0002_app.js`,
          mime_type: 'application/javascript',
          size_bytes: 42910,
          sha256: 'ef2d127de37b942baad06145e54b0c619a1f22327b2ebbcfbec78f5564afe39d',
          magic_ok: true,
          magic_note: 'ok',
        },
        {
          url: `${active.url.replace(/\/$/, '')}/assets/logo.png`,
          local_path: `${out_dir}\\assets\\0003_logo.png`,
          mime_type: 'image/png',
          size_bytes: 9640,
          sha256: '7902699be42c8a8e46fbbb4501726517e86b22c56a189f7625a6da49081b2451',
          magic_ok: true,
          magic_note: 'valid PNG signature',
        },
      ].slice(0, max_assets);
      const total_bytes = assets.reduce((acc, a) => acc + a.size_bytes, 6480);
      const suspicious_count = assets.filter((a) => !a.magic_ok).length;
      s.addJournal('mirror_capture', aid, `离线站点取证镜像 (${assets.length} 资产, 可疑 ${suspicious_count})`, out_dir);
      return {
        url: active.url,
        title: active.title || 'Example Domain',
        out_dir,
        html_path: `${out_dir}\\index.html`,
        mhtml_path: `${out_dir}\\snapshot.mhtml`,
        manifest_path: `${out_dir}\\mirror-manifest.json`,
        asset_count: assets.length,
        suspicious_count,
        total_bytes,
        assets,
      };
    }

    case 'page.handle_dialog': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const accept = Boolean(p.accept);
      const prompt_text = p.prompt_text != null && String(p.prompt_text).length > 0 ? String(p.prompt_text) : null;
      const arm_upcoming = Boolean(p.arm_upcoming);
      return {
        ok: true,
        handled_active: true,
        armed_upcoming: arm_upcoming,
        accept,
        prompt_text,
      };
    }

    case 'page.webmcp_list': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const tabs = s.tabsByAvatar.get(aid) || [];
      const active = tabs[0] || { url: 'https://example.org/' };
      return {
        supported: true,
        url: active.url,
        tools: [
          {
            name: 'search_docs',
            description: 'Search page documentation index via navigator.modelContext (Preview)',
            inputSchema: {
              type: 'object',
              properties: { query: { type: 'string' } },
              required: ['query'],
            },
            annotations: { readOnlyHint: true },
          },
        ],
      };
    }

    case 'page.webmcp_call': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const tool_name = String(p.tool_name || '').trim();
      if (!tool_name) throw new Error('tool_name must not be empty');
      return {
        supported: true,
        ok: true,
        tool: tool_name,
        result: { preview: true, arguments: p.arguments || {}, hits: 3 },
      };
    }

    case 'page.time_pump': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const dt_ms = Number.isFinite(Number(p.dt_ms)) ? Number(p.dt_ms) : 16;
      const frames = Math.max(1, Math.floor(Number(p.frames) || 1));
      const clk = s.virtualClockByAvatar.get(aid) || { epochMs: 1700000000000, perfNow: 0, seed: 42 };
      if (p.reseed != null && String(p.reseed).trim() !== '') {
        clk.seed = (Number(p.reseed) || 0) >>> 0;
      }
      clk.epochMs += dt_ms * frames;
      clk.perfNow += dt_ms * frames;
      s.virtualClockByAvatar.set(aid, clk);
      return {
        ok: true,
        avatar_id: aid,
        epochMs: clk.epochMs,
        perfNow: clk.perfNow,
        framesPumped: frames,
        callbacksRun: frames,
        reseeded: p.reseed != null && String(p.reseed).trim() !== '' ? clk.seed : null,
      };
    }

    case 'snapshot.visual_diff': {
      const a = String(p.image_a_base64 || '').trim();
      const b = String(p.image_b_base64 || '').trim();
      if (!a || !b) throw new Error('Both image_a_base64 and image_b_base64 are required');
      const same = a === b;
      const lenDelta = Math.abs(a.length - b.length);
      let diffChars = 0;
      const sampleLen = Math.min(a.length, b.length, 600);
      for (let i = 0; i < sampleLen; i++) {
        if (a.charCodeAt(i) !== b.charCodeAt(i)) diffChars++;
      }
      const mean_diff_pct = same ? 0 : Number(Math.min(48.5, Math.max(1.25, (diffChars / Math.max(1, sampleLen)) * 22 + lenDelta * 0.01)).toFixed(3));
      const max_cell_diff_pct = same ? 0 : Number(Math.min(92.0, mean_diff_pct * 3.8 + 4.2).toFixed(3));
      const changed_cells = same ? 0 : Math.min(2560, Math.max(12, Math.round((mean_diff_pct / 100) * 2560)));
      const top_hotspots = same
        ? []
        : [
            { row: 14, col: 28, delta_luma: Number((max_cell_diff_pct * 0.85).toFixed(2)), delta_rgb: Number(max_cell_diff_pct.toFixed(2)) },
            { row: 15, col: 29, delta_luma: Number((max_cell_diff_pct * 0.72).toFixed(2)), delta_rgb: Number((max_cell_diff_pct * 0.82).toFixed(2)) },
            { row: 18, col: 12, delta_luma: Number((mean_diff_pct * 1.4).toFixed(2)), delta_rgb: Number((mean_diff_pct * 1.65).toFixed(2)) },
          ];
      return {
        grid_cols: 64,
        grid_rows: 40,
        width_a: 960,
        height_a: 540,
        width_b: 960,
        height_b: 540,
        mean_diff_pct,
        max_cell_diff_pct,
        changed_cells,
        total_cells: 2560,
        blank_frame_a: false,
        blank_frame_b: false,
        identical: same,
        top_hotspots,
      };
    }

    case 'debug.toggle_inpage_devtools': {
      const aid = p.avatar_id || p.id;
      const av = s.avatars.find((x) => x.id === aid);
      if (!av) throw new Error(`Avatar not found: ${aid}`);
      const prev = Boolean(s.inpageDevtoolsByAvatar.get(aid) ?? av.extensions?.inpage_devtools);
      const enabled = p.enable != null ? Boolean(p.enable) : !prev;
      s.inpageDevtoolsByAvatar.set(aid, enabled);
      if (p.persist) {
        if (!av.extensions) av.extensions = { extension_dirs: [], preload_scripts: [], inpage_devtools: false };
        av.extensions.inpage_devtools = enabled;
      }
      s.addJournal('inpage_devtools', aid, `${enabled ? '开启' : '关闭'}页内慧眼浮窗`, p.persist ? 'persisted=true' : 'session-only');
      return {
        ok: true,
        avatar_id: aid,
        enabled,
        persisted: Boolean(p.persist),
        transport: ['webkit', 'gecko', 'custom'].includes(av.kernel?.kind) ? 'local_proxy_html_inject' : 'cdp_preload_and_eval',
      };
    }

    case 'proxy.set_resource_block': {
      const aid = p.avatar_id || p.id;
      const av = s.avatars.find((x) => x.id === aid);
      if (!av) throw new Error(`Avatar not found: ${aid}`);
      const blocked_resource_types = Array.isArray(p.blocked_resource_types)
        ? [...new Set(p.blocked_resource_types.map((x) => String(x).trim().toLowerCase()).filter(Boolean))]
        : [];
      av.network.blocked_resource_types = blocked_resource_types;
      s.addJournal('proxy_resource_block', aid, `更新资源类型过滤 (${blocked_resource_types.join(', ') || 'none'})`);
      return {
        ok: true,
        avatar_id: aid,
        blocked_resource_types,
        count: blocked_resource_types.length,
        live_applied: s.states.has(aid),
      };
    }

    case 'proxy.set_ssrf_guard': {
      const aid = p.avatar_id || p.id;
      const av = s.avatars.find((x) => x.id === aid);
      if (!av) throw new Error(`Avatar not found: ${aid}`);
      const block_private_networks = Boolean(p.block_private_networks);
      const blocked_cidrs = Array.isArray(p.blocked_cidrs)
        ? p.blocked_cidrs.map((x) => String(x).trim()).filter(Boolean)
        : [];
      av.network.block_private_networks = block_private_networks;
      av.network.blocked_cidrs = blocked_cidrs;
      if (block_private_networks || blocked_cidrs.length > 0) av.network.use_local_proxy = true;
      s.addJournal('proxy_ssrf_guard', aid, `更新 SSRF 防护 (private=${block_private_networks}, cidrs=${blocked_cidrs.length})`);
      return {
        ok: true,
        avatar_id: aid,
        block_private_networks,
        blocked_cidrs,
        live_applied: s.states.has(aid),
      };
    }

    case 'script.record_start': {
      s.recordingState.active = true;
      s.recordingState.avatar_id = p.avatar_id || p.id || null;
      s.recordingState.name = String(p.name || '').trim() || `录制脚本 ${new Date().toTimeString().slice(0, 5)}`;
      s.recordingState.description = String(p.description || '').trim();
      s.recordingState.started_at = nowIso();
      s.recordingState.steps = [];
      s.addJournal('script_record_start', s.recordingState.avatar_id, `开始录制回放脚本「${s.recordingState.name}」`);
      return {
        recording: true,
        avatar_id: s.recordingState.avatar_id,
        name: s.recordingState.name,
        description: s.recordingState.description,
        started_at: s.recordingState.started_at,
        step_count: 0,
      };
    }

    case 'script.record_stop': {
      const wasActive = s.recordingState.active;
      const shouldSave = p.save !== false;
      const name = String(p.name || s.recordingState.name || '').trim() || `录制脚本 ${new Date().toTimeString().slice(0, 5)}`;
      const description = String(p.description ?? s.recordingState.description ?? '').trim();
      const aid = s.recordingState.avatar_id || 'avk-agent-01';
      const recordedSteps = s.recordingState.steps.length
        ? structuredClone(s.recordingState.steps)
        : [
            { command: 'page.wait_for', params: { avatar_id: aid, wait_until: 'settled', timeout_ms: 5000 }, note: 'Wait settled', recorded_at: nowIso() },
            { command: 'page.markdown', params: { avatar_id: aid, strip_mode: 'clutter' }, note: 'Extract markdown', recorded_at: nowIso() },
          ];
      s.recordingState.active = false;
      s.recordingState.steps = [];
      let savedScript = null;
      if (shouldSave) {
        const readOnlyCmds = new Set(['ping', 'tab.list', 'tab.navigate', 'tab.open', 'page.wait_for', 'page.scroll', 'page.pdf', 'page.markdown', 'page.structured_data', 'agent.dom_snapshot', 'debug.screenshot']);
        const read_only_safe = recordedSteps.every((st) => readOnlyCmds.has(st.command));
        const ts = nowIso();
        savedScript = {
          id: uid('scr'),
          name,
          description,
          avatar_id: aid,
          steps: recordedSteps,
          read_only_safe,
          created_at: ts,
          updated_at: ts,
        };
        s.scripts.unshift(savedScript);
        s.addJournal('script_record_stop', aid, `保存录制脚本「${savedScript.name}」(${savedScript.steps.length} 步)`);
      }
      return {
        recording: false,
        was_active: wasActive,
        saved: shouldSave,
        script: savedScript ? structuredClone(savedScript) : null,
      };
    }

    case 'script.list':
      return {
        recording: s.recordingState.active,
        recording_name: s.recordingState.active ? s.recordingState.name : null,
        recording_steps: s.recordingState.active ? s.recordingState.steps.length : 0,
        scripts: structuredClone(s.scripts),
      };

    case 'script.delete': {
      const id = String(p.id || '').trim();
      const idx = s.scripts.findIndex((x) => x.id === id);
      if (idx < 0) throw new Error(`Script not found: ${id}`);
      const [removed] = s.scripts.splice(idx, 1);
      s.addJournal('script_delete', removed.avatar_id, `删除脚本「${removed.name}」`);
      return { ok: true, deleted: id };
    }

    case 'script.export': {
      const id = String(p.id || '').trim();
      const sc = s.scripts.find((x) => x.id === id);
      if (!sc) throw new Error(`Script not found: ${id}`);
      const fmt = String(p.format || 'js').trim().toLowerCase() === 'python' || String(p.format || '').trim().toLowerCase() === 'py' ? 'python' : 'js';
      const stepsJson = JSON.stringify(sc.steps.map((st) => ({ command: st.command, params: st.params, note: st.note })), null, 2);
      const code = fmt === 'python'
        ? [
            '#!/usr/bin/env python3',
            `# Avalokite Zero-Token Replay Script: ${sc.name}`,
            'import json, os, urllib.request',
            'ENDPOINT = os.environ.get("AVK_PUMEN_URL", "http://127.0.0.1:17890").rstrip("/") + "/pumen"',
            `STEPS = json.loads(${JSON.stringify(stepsJson)})`,
            'for i, step in enumerate(STEPS, 1):',
            '    body = json.dumps({"command": step["command"], "params": step.get("params", {})}).encode()',
            '    req = urllib.request.Request(ENDPOINT, data=body, headers={"Content-Type": "application/json"})',
            '    with urllib.request.urlopen(req, timeout=30) as r:',
            '        print(f"[{i}/{len(STEPS)}] {step[\'command\']}:", r.status)',
          ].join('\n')
        : [
            '#!/usr/bin/env node',
            `// Avalokite Zero-Token Replay Script: ${sc.name}`,
            'const ENDPOINT = (process.env.AVK_PUMEN_URL || "http://127.0.0.1:17890").replace(/\\/+$/, "") + "/pumen";',
            `const STEPS = ${stepsJson};`,
            'for (let i = 0; i < STEPS.length; i++) {',
            '  const step = STEPS[i];',
            '  const res = await fetch(ENDPOINT, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(step) });',
            '  console.log(`[${i + 1}/${STEPS.length}] ${step.command}:`, (await res.json()).ok);',
            '}',
          ].join('\n');
      return {
        id: sc.id,
        name: sc.name,
        format: fmt,
        filename: `${sc.id}.${fmt === 'python' ? 'py' : 'mjs'}`,
        code,
      };
    }

    case 'script.run': {
      const id = String(p.id || '').trim();
      const sc = s.scripts.find((x) => x.id === id);
      if (!sc) throw new Error(`Script not found: ${id}`);
      const read_only = Boolean(p.read_only);
      const targetAvatar = p.avatar_id || sc.avatar_id || 'avk-agent-01';
      if (read_only && !sc.read_only_safe) {
        return {
          ok: true,
          id: sc.id,
          avatar_id: targetAvatar,
          read_only: true,
          blocked_mutating: true,
          total_steps: sc.steps.length,
          executed_steps: 0,
          skipped_steps: sc.steps.length,
          note: 'Read-only dry-run skipped mutating steps safely.',
          results: sc.steps.map((st, idx) => ({ index: idx, command: st.command, status: 'skipped_mutating' })),
        };
      }
      s.addJournal('script_run', targetAvatar, `回放脚本「${sc.name}」(${read_only ? '只读演练' : '正常执行'}, ${sc.steps.length} 步)`);
      return {
        ok: true,
        id: sc.id,
        avatar_id: targetAvatar,
        read_only,
        blocked_mutating: false,
        total_steps: sc.steps.length,
        executed_steps: sc.steps.length,
        skipped_steps: 0,
        results: sc.steps.map((st, idx) => ({ index: idx, command: st.command, ok: true })),
      };
    }

    case 'gateway.endpoints': {
      const filterId = p.avatar_id || p.id || null;
      const endpoints = [];
      for (const [aid, st] of s.states.entries()) {
        if (!st.running) continue;
        if (filterId && aid !== filterId) continue;
        const av = s.avatars.find((x) => x.id === aid);
        if (!av) continue;
        endpoints.push({
          avatar_id: aid,
          avatar_name: av.name,
          enabled: av.access?.cdp_gateway_enabled !== false,
          http_path: `/cdp/${aid}`,
          ws_url: `ws://127.0.0.1:17890/cdp/${aid}`,
          json_version_url: `http://127.0.0.1:17890/cdp/${aid}/json/version`,
          direct_cdp_port: st.cdp_port || null,
          active_ws_clients: aid === 'avk-agent-01' ? 1 : 0,
          idle_timeout_secs: av.access?.idle_timeout_secs || 0,
        });
      }
      return {
        base_url: 'http://127.0.0.1:17890',
        ws_base_url: 'ws://127.0.0.1:17890',
        cswsh_origin_guard: true,
        heartbeat_secs: 30,
        endpoints,
      };
    }

    case 'system.doctor': {
      const pwCount = s.kernels.filter((k) => k.source === 'playwright').length;
      const sysCount = s.kernels.filter((k) => k.source === 'system').length;
      return {
        ok: true,
        version: '0.0.2',
        platform: 'windows',
        checked_at: nowIso(),
        offline_only: true,
        checks: [
          { id: 'os_platform', category: 'OS', status: 'ok', summary: 'Windows 10/11 x64 · 127.0.0.1 loopback ready', detail: 'Zero network calls performed during self-diagnostics.' },
          { id: 'dwm_composition', category: 'DWM', status: 'ok', summary: 'Desktop Window Manager (DWM) composition active', detail: 'Required for frameless corners and SetWindowDisplayAffinity capture protection.' },
          { id: 'webview2_runtime', category: 'WebView2', status: 'ok', summary: 'Microsoft Edge WebView2 runtime healthy', detail: 'Static M3 workbench loads strictly from local assets.' },
          { id: 'playwright_kernels', category: 'Kernels', status: 'ok', summary: `${pwCount} Playwright managed kernel(s) discovered`, detail: 'Chromium / Firefox / WebKit isolated homes.' },
          { id: 'host_browsers', category: 'Host Browsers', status: 'ok', summary: `${sysCount} installed host browser(s) detected`, detail: 'Read-only discovery; original profiles untouched.' },
          { id: 'sqlite_store', category: 'SQLite', status: 'ok', summary: 'Local SQLite WAL metadata store readable & writable', detail: `${s.avatars.length} avatars, ${s.snapshots.length} snapshots, ${s.scripts.length} scripts.` },
          { id: 'tier2_hook_dll', category: 'Hook DLL', status: 'warn', summary: 'Optional AvalokiteHook.dll absent — Tier 3 baseline active', detail: 'Tier 3 CLI + isolated Home operates with zero DLL injection.' },
        ],
      };
    }

    case 'system.env_keys':
      return {
        keys: [...s.previewEnvKeys],
        count: s.previewEnvKeys.length,
        prefix: 'AVK_',
        values_exposed: false,
      };

    case 'page.scroll': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const ci = s.agentCanvasState.get(aid) || { lastClick: null, typedText: '', lastKey: '', htmlTitle: 'Preview', scrollX: 0, scrollY: 0 };
      if (p.x != null) ci.scrollX = Number(p.x) || 0;
      if (p.y != null) ci.scrollY = Number(p.y) || 0;
      if (p.delta_x != null) ci.scrollX = Math.max(0, (ci.scrollX || 0) + Number(p.delta_x));
      if (p.delta_y != null) ci.scrollY = Math.max(0, (ci.scrollY || 0) + Number(p.delta_y));
      s.agentCanvasState.set(aid, ci);
      return { ok: true, scroll_x: ci.scrollX || 0, scroll_y: ci.scrollY || 0, selector: p.selector || null };
    }

    case 'page.emulate_media': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const ci = s.agentCanvasState.get(aid) || { lastClick: null, typedText: '', lastKey: '', htmlTitle: 'Preview' };
      ci.media = p.media || '';
      ci.colorScheme = p.color_scheme || '';
      ci.reducedMotion = p.reduced_motion || '';
      s.agentCanvasState.set(aid, ci);
      return {
        ok: true,
        avatar_id: aid,
        media: p.media || null,
        color_scheme: p.color_scheme || null,
        reduced_motion: p.reduced_motion || null,
      };
    }

    case 'page.set_download_dir': {
      const aid = p.avatar_id || p.id;
      const av = s.avatars.find((x) => x.id === aid);
      if (!av) throw new Error(`Avatar not found: ${aid}`);
      const download_path = String(p.download_path || '').trim();
      if (!download_path) throw new Error('download_path must not be empty');
      av.home.downloads_dir = download_path;
      return {
        ok: true,
        avatar_id: aid,
        download_path,
        live_applied: s.states.has(aid),
      };
    }

    // ─── Wave 3: Proxy Virtual Hosts, Blocklist, Latency & Clear Traffic ─
    case 'proxy.set_host_overrides': {
      const aid = p.avatar_id || p.id;
      const av = s.avatars.find((x) => x.id === aid);
      if (!av) throw new Error(`Avatar not found: ${aid}`);
      const host_overrides = p.host_overrides && typeof p.host_overrides === 'object' ? structuredClone(p.host_overrides) : {};
      av.network.host_overrides = host_overrides;
      const count = Object.keys(host_overrides).length;
      if (count > 0) av.network.use_local_proxy = true;
      return { ok: true, avatar_id: aid, count, live_applied: s.states.has(aid) };
    }

    case 'proxy.set_blocked_hosts': {
      const aid = p.avatar_id || p.id;
      const av = s.avatars.find((x) => x.id === aid);
      if (!av) throw new Error(`Avatar not found: ${aid}`);
      const blocked_hosts = Array.isArray(p.blocked_hosts) ? [...p.blocked_hosts] : [];
      av.network.blocked_hosts = blocked_hosts;
      if (blocked_hosts.length > 0) av.network.use_local_proxy = true;
      return { ok: true, avatar_id: aid, count: blocked_hosts.length, live_applied: s.states.has(aid) };
    }

    case 'proxy.set_latency': {
      const aid = p.avatar_id || p.id;
      const av = s.avatars.find((x) => x.id === aid);
      if (!av) throw new Error(`Avatar not found: ${aid}`);
      const latency_ms = Math.max(0, Number(p.latency_ms) || 0);
      av.network.latency_ms = latency_ms;
      if (latency_ms > 0) av.network.use_local_proxy = true;
      return { ok: true, avatar_id: aid, latency_ms, live_applied: s.states.has(aid) };
    }

    case 'proxy.traffic_clear': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      s.trafficByAvatar.set(aid, []);
      return { ok: true, avatar_id: aid, cleared: true };
    }

    // ─── Wave 3: Process Tree Metrics & Guarded String Extractor ─────────
    case 'debug.metrics': {
      const aid = p.avatar_id || p.id;
      const st = s.states.get(aid);
      if (!st) throw new Error('Avatar is not running');
      const processes = [
        { pid: st.pid, parent_pid: 4120, name: 'chrome.exe (browser)', threads: 28, working_set_bytes: 71722598, private_bytes: 51380224 },
        { pid: st.pid + 12, parent_pid: st.pid, name: 'chrome.exe (gpu-process)', threads: 14, working_set_bytes: 46347059, private_bytes: 34603008 },
        { pid: st.pid + 24, parent_pid: st.pid, name: 'chrome.exe (network-service)', threads: 9, working_set_bytes: 22858956, private_bytes: 15728640 },
        { pid: st.pid + 36, parent_pid: st.pid, name: 'chrome.exe (renderer)', threads: 16, working_set_bytes: 31247564, private_bytes: 24117248 },
      ];
      const total_threads = processes.reduce((a, b) => a + b.threads, 0);
      const total_ws = processes.reduce((a, b) => a + b.working_set_bytes, 0);
      const total_priv = processes.reduce((a, b) => a + b.private_bytes, 0);
      return {
        root_pid: st.pid,
        process_count: processes.length,
        total_threads,
        total_working_set_mb: Number((total_ws / (1024 * 1024)).toFixed(1)),
        total_private_mb: Number((total_priv / (1024 * 1024)).toFixed(1)),
        processes,
      };
    }

    case 'debug.extract_strings': {
      const aid = p.avatar_id || p.id;
      if (!s.states.has(aid)) throw new Error('Avatar is not running');
      const minLen = Math.max(4, Number(p.min_len) || 6);
      const maxResults = Math.max(1, Math.min(500, Number(p.max_results) || 100));
      const samples = [
        { address: '0x00007ff614001240', encoding: 'UTF-8', text: 'https://example.org/api/config.json' },
        { address: '0x00007ff614002880', encoding: 'UTF-8', text: 'Avalokite-Managed-Avatar-Runtime/0.0.2' },
        { address: '0x0000020a180042a0', encoding: 'UTF-16LE', text: 'C:\\Users\\User\\AppData\\Local\\Avalokite\\avatars\\avk-agent-01' },
        { address: '0x0000020a180054c0', encoding: 'UTF-8', text: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/131.0.0.0' },
        { address: '0x0000020a18007110', encoding: 'UTF-16LE', text: 'Cache-Control: no-store, must-revalidate' },
        { address: '0x0000020a18009a00', encoding: 'UTF-8', text: 'X-Avalokite-Avatar: avk-agent-01' },
      ];
      return samples.filter((it) => it.text.length >= minLen).slice(0, maxResults);
    }

    case 'schedule.list':
      return structuredClone(s.schedules);

    case 'schedule.upsert': {
      const rule = structuredClone(p);
      if (!rule.id) rule.id = uid('sched');
      const idx = s.schedules.findIndex((r) => r.id === rule.id);
      if (idx >= 0) s.schedules[idx] = rule;
      else s.schedules.unshift(rule);
      return structuredClone(rule);
    }

    case 'schedule.delete': {
      const idx = s.schedules.findIndex((r) => r.id === p.id);
      if (idx >= 0) s.schedules.splice(idx, 1);
      return { ok: true };
    }

    case 'journal.list':
      return structuredClone(s.journal.slice(0, p.limit || 100));

    default:
      throw new Error(`Unknown Pumen command: ${cmd}`);
  }
}
