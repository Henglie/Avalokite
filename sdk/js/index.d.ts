export const SDK_VERSION: string;
export const DEFAULT_PUMEN_URL: string;

export type PresetKind = 'headless' | 'agent_headed' | 'bare_chromium' | 'game_wasm' | 'custom';
export type ComponentKind =
  | 'kernel'
  | 'home'
  | 'network'
  | 'identity'
  | 'extensions'
  | 'window'
  | 'access'
  | 'cookies'
  | 'bookmarks'
  | 'storage';
export type WindowArrangeMode = 'tile' | 'cascade' | 'minimize' | 'restore' | 'focus';
export type HomeSliceKind =
  | 'bookmarks'
  | 'preferences'
  | 'extensions'
  | 'local_storage'
  | 'indexed_db'
  | 'cache'
  | 'history'
  | 'cookies_db';

export interface AvalokiteClientOptions {
  baseUrl?: string;
  timeoutMs?: number;
  fetchImpl?: typeof fetch;
}

export interface PingResult {
  app: string;
  name_zh: string;
  version: string;
  data_root: string;
  kernels_dir: string;
  hook_dll_available: boolean;
}

export interface AvatarRuntimeState {
  avatar_id: string;
  running: boolean;
  suspended: boolean;
  pid: number | null;
  cdp_port: number | null;
  cdp_ws_url: string | null;
  local_proxy_port: number | null;
  started_at: string | null;
  memory_mb: number | null;
  process_count: number | null;
  effective_tier: string;
}

export interface RewriteRule {
  id?: string;
  name: string;
  enabled?: boolean;
  url_pattern: string;
  set_request_headers?: Record<string, string>;
  set_response_headers?: Record<string, string>;
  replace_status?: number | null;
  replace_content_type?: string | null;
  replace_body?: string | null;
}

export interface ScreenshotResult {
  format: string;
  base64: string;
}

export interface TakeoverCreateOptions {
  name: string;
  executablePath: string;
  recipeId: string;
  sourceProfileDir?: string;
  copyComponents?: ComponentKind[];
  mobileEmulation?: boolean;
}

export class AvalokiteError extends Error {
  readonly command: string | null;
  readonly status: number | null;
  readonly response: unknown;
  constructor(
    message: string,
    meta?: { command?: string; status?: number; response?: unknown }
  );
}

export class AvalokiteClient {
  readonly baseUrl: string;
  readonly endpoint: string;
  readonly timeoutMs: number;

  constructor(options?: string | AvalokiteClientOptions);

  call<T = unknown>(command: string, params?: Record<string, unknown>): Promise<T>;

  ping(): Promise<PingResult>;
  runtimeStates(): Promise<AvatarRuntimeState[]>;
  cdpEndpoint(avatarId: string, options?: { preferWs?: boolean }): Promise<string>;
  gatewayCdpUrl(avatarId: string): string;

  avatarList(): Promise<{ avatars: Record<string, unknown>[]; states: AvatarRuntimeState[] }>;
  avatarGet(id: string): Promise<Record<string, unknown>>;
  avatarUpsert(profile: Record<string, unknown>): Promise<Record<string, unknown>>;
  avatarDelete(id: string, options?: { deleteDataDir?: boolean }): Promise<{ deleted: string }>;
  avatarClone(
    id: string,
    options?: { name?: string; copyHomeFiles?: boolean }
  ): Promise<Record<string, unknown>>;
  avatarBatchCreate(
    prefix: string,
    options?: { count?: number; preset?: PresetKind; dojo?: string }
  ): Promise<Record<string, unknown>[]>;
  avatarSwapComponents(
    targetId: string,
    sourceId: string,
    components: ComponentKind[]
  ): Promise<Record<string, unknown>>;
  avatarLaunch(id: string): Promise<AvatarRuntimeState>;
  avatarStop(id: string): Promise<{ stopped: string; ephemeral_recycled?: boolean }>;
  avatarStopAll(): Promise<{ stopped_count: number }>;

  presetList(): Promise<Record<string, unknown>[]>;
  presetCreate(name: string, preset: PresetKind): Promise<Record<string, unknown>>;

  kernelList(): Promise<Record<string, unknown>[]>;
  kernelMatrix(): Promise<Record<string, unknown>[]>;
  kernelInstallHint(target?: string): Promise<{ command: string }>;
  kernelInstallStart(
    target?: 'chromium' | 'firefox' | 'webkit' | 'all',
    options?: { proxyUrl?: string }
  ): Promise<{ task_id: string; status: string; target: string; command: string }>;
  kernelInstallStatus(options?: {
    taskId?: string;
  }): Promise<{ tasks: Record<string, unknown>[] }>;
  kernelRegister(record: Record<string, unknown>): Promise<Record<string, unknown>>;

  recipeList(): Promise<Record<string, unknown>[]>;
  recipeUpsert(recipe: Record<string, unknown>): Promise<Record<string, unknown>>;
  recipeDelete(id: string): Promise<{ ok: boolean; deleted: string }>;
  recipeMobileUaPresets(): Promise<Record<string, unknown>[]>;
  takeoverInspect(dir: string): Promise<Record<string, unknown>>;
  takeoverDiscoverProfiles(): Promise<Record<string, unknown>[]>;
  takeoverProbeBinary(path: string): Promise<Record<string, unknown>>;
  takeoverLiveProbe(
    executablePath: string,
    options?: { isolateEnvDirs?: boolean }
  ): Promise<{
    executable_path: string;
    launched: boolean;
    cdp_available: boolean;
    cdp_browser: string | null;
    ua_override_ok: boolean;
    duration_ms: number;
    note: string;
  }>;
  takeoverCreate(options: TakeoverCreateOptions): Promise<Record<string, unknown>>;

  tabList(id: string): Promise<Record<string, unknown>[]>;
  tabOpen(id: string, url: string): Promise<Record<string, unknown>>;
  tabClose(id: string, tabId: string): Promise<{ result: string }>;
  tabNavigate(id: string, url: string, options?: { tabId?: string }): Promise<unknown>;
  tabActivate(avatarId: string, tabId: string): Promise<Record<string, unknown>>;

  cookieList(id: string): Promise<Record<string, unknown>[]>;
  cookieSet(
    id: string,
    cookieOrCookies: Record<string, unknown> | Record<string, unknown>[]
  ): Promise<{ injected: number }>;
  cookieDelete(
    id: string,
    name: string,
    options?: { domain?: string; url?: string }
  ): Promise<{ ok: boolean }>;
  cookieExportNetscape(id: string): Promise<{ text: string; count: number }>;
  cookieImportNetscape(id: string, text: string): Promise<{ parsed: number; injected: number }>;

  bookmarkList(id: string): Promise<Record<string, unknown>[]>;
  bookmarkAdd(
    id: string,
    name: string,
    url: string,
    options?: { folder?: string }
  ): Promise<Record<string, unknown>>;
  bookmarkDelete(id: string, url: string): Promise<{ removed: number }>;
  bookmarkMerge(id: string, sourceDir: string): Promise<{ added: number; skipped: number }>;
  bookmarkExportHtml(id: string): Promise<{ html: string; count: number }>;
  bookmarkImportHtml(id: string, html: string): Promise<{ added: number; skipped: number }>;

  historyList(
    id: string,
    options?: { query?: string; limit?: number }
  ): Promise<Record<string, unknown>>;
  extensionList(id: string): Promise<Record<string, unknown>[]>;
  extensionInspectDir(dir: string): Promise<Record<string, unknown>>;
  installExtensionArchive(
    avatarId: string,
    archivePath: string
  ): Promise<{ extension: Record<string, unknown>; extension_dirs: string[] }>;

  libraryList(options?: {
    kind?: 'identity' | 'network' | 'script' | 'rewrite';
  }): Promise<Record<string, unknown>[]>;
  libraryUpsert(template: Record<string, unknown>): Promise<Record<string, unknown>>;
  libraryDelete(id: string): Promise<{ ok: boolean }>;
  libraryApply(avatarId: string, templateId: string): Promise<Record<string, unknown>>;

  identityVerify(id: string, options?: { tabId?: string }): Promise<Record<string, unknown>>;
  cacheClear(id: string): Promise<{ ok: boolean }>;

  storageGet(id: string, options?: { tabId?: string }): Promise<Record<string, unknown>>;
  storageSet(
    id: string,
    key: string,
    value: string,
    options?: { kind?: 'local' | 'session'; tabId?: string }
  ): Promise<{ ok: boolean }>;
  clearBrowsingData(
    avatarId: string,
    options?: {
      clearCookies?: boolean;
      clearCache?: boolean;
      clearStorage?: boolean;
      origin?: string;
      tabId?: string;
    }
  ): Promise<{
    cookies_cleared: boolean;
    cache_cleared: boolean;
    storage_cleared: boolean;
    origin: string | null;
  }>;

  screenshot(
    id: string,
    options?: {
      format?: 'png' | 'jpeg' | 'webp';
      quality?: number;
      fullPage?: boolean;
      autoJpegFallback?: boolean;
      tabId?: string;
    }
  ): Promise<ScreenshotResult>;
  agentClick(
    id: string,
    x: number,
    y: number,
    options?: { button?: 'left' | 'right' | 'middle'; tabId?: string }
  ): Promise<{ ok: boolean }>;
  agentType(id: string, text: string, options?: { tabId?: string }): Promise<{ ok: boolean }>;
  agentKey(id: string, key: string, options?: { tabId?: string }): Promise<{ ok: boolean }>;
  agentDomSnapshot(
    id: string,
    options?: { tabId?: string; maxNodes?: number }
  ): Promise<Record<string, unknown>>;
  agentAct(
    id: string,
    target: string | null | undefined,
    action:
      | 'click'
      | 'double_click'
      | 'right_click'
      | 'hover'
      | 'focus'
      | 'type'
      | 'fill'
      | 'press'
      | 'select_option'
      | 'check'
      | 'uncheck'
      | 'upload_file'
      | 'back'
      | 'forward'
      | 'reload',
    options?: {
      text?: string;
      value?: string;
      files?: string[];
      smooth?: boolean;
      waitActionable?: boolean;
      timeoutMs?: number;
      tabId?: string;
    }
  ): Promise<Record<string, unknown>>;
  agentScrollWheel(
    avatarId: string,
    options?: {
      x?: number;
      y?: number;
      deltaX?: number;
      deltaY?: number;
      smooth?: boolean;
      tabId?: string;
    }
  ): Promise<Record<string, unknown>>;
  evalJs(
    id: string,
    expression: string,
    options?: { tabId?: string }
  ): Promise<{ value: unknown }>;
  cdpRaw(
    id: string,
    method: string,
    params?: Record<string, unknown>,
    options?: { tabId?: string }
  ): Promise<unknown>;
  replacePage(id: string, html: string, options?: { tabId?: string }): Promise<{ ok: boolean }>;

  proxySeclusion(id: string, offline: boolean): Promise<{ offline: boolean }>;
  proxyRulesSet(id: string, rules: RewriteRule[]): Promise<{ ok: boolean }>;
  proxyTraffic(id: string, options?: { limit?: number }): Promise<Record<string, unknown>[]>;

  snapshotFreeze(
    id: string,
    options?: { name?: string; includeFiles?: boolean; notes?: string }
  ): Promise<Record<string, unknown>>;
  snapshotList(options?: { avatarId?: string }): Promise<Record<string, unknown>[]>;
  snapshotRestore(snapshotId: string): Promise<Record<string, unknown>>;
  snapshotDelete(snapshotId: string): Promise<{ ok: boolean }>;
  snapshotDiff(snapshotA: string, snapshotB: string): Promise<Record<string, unknown>>;
  snapshotHotFreeze(
    id: string,
    options?: { name?: string; includeFiles?: boolean }
  ): Promise<{ snapshot: Record<string, unknown>; suspended_processes: number }>;
  snapshotHotThaw(
    id: string,
    options?: { snapshotId?: string }
  ): Promise<{ resumed_processes: number; restored: unknown }>;

  packExport(
    id: string,
    outPath: string,
    options?: { components?: ComponentKind[]; includeHomeFiles?: boolean; password?: string }
  ): Promise<Record<string, unknown>>;
  packImport(
    packPath: string,
    options?: { password?: string; intoAvatarId?: string }
  ): Promise<Record<string, unknown>>;

  routeList(): Promise<Record<string, unknown>[]>;
  routeUpsert(rule: Record<string, unknown>): Promise<Record<string, unknown>>;
  routeDelete(id: string): Promise<{ ok: boolean }>;
  dispatchUrl(url: string, options?: { avatarId?: string }): Promise<Record<string, unknown>>;
  routePendingList(): Promise<Record<string, unknown>[]>;
  routeResolvePending(
    pendingId: string,
    options?: { avatarId?: string; rememberHostRule?: boolean; dismiss?: boolean }
  ): Promise<Record<string, unknown>>;

  protocolStatus(scheme: string): Promise<Record<string, unknown>>;
  protocolRegister(scheme: string, options?: { cliPath?: string }): Promise<Record<string, unknown>>;
  protocolUnregister(scheme: string): Promise<{ ok: boolean }>;

  windowList(): Promise<Record<string, unknown>[]>;
  windowArrange(
    mode?: WindowArrangeMode,
    options?: { avatarIds?: string[] }
  ): Promise<{ arranged: number }>;

  scheduleList(): Promise<Record<string, unknown>[]>;
  scheduleUpsert(rule: Record<string, unknown>): Promise<Record<string, unknown>>;
  scheduleDelete(id: string): Promise<{ ok: boolean }>;
  journalList(options?: { limit?: number }): Promise<Record<string, unknown>[]>;

  debugProcs(id: string): Promise<Record<string, unknown>[]>;
  debugSuspend(id: string): Promise<{ suspended_processes: number }>;
  debugResume(id: string): Promise<{ resumed_processes: number }>;
  debugModules(id: string, options?: { pid?: number }): Promise<Record<string, unknown>[]>;
  debugMemoryMap(
    id: string,
    options?: { pid?: number; limit?: number }
  ): Promise<Record<string, unknown>[]>;
  debugReadMemory(
    id: string,
    address: string | number,
    options?: { pid?: number; size?: number }
  ): Promise<Record<string, unknown>>;
  debugSearchMemory(
    id: string,
    query: string,
    options?: { pid?: number; hexMode?: boolean; maxMatches?: number }
  ): Promise<Record<string, unknown>[]>;
  debugMetrics(avatarId: string): Promise<Record<string, unknown>>;
  debugExtractStrings(
    avatarId: string,
    options?: { pid?: number; minLen?: number; maxResults?: number }
  ): Promise<Record<string, unknown>[]>;

  prefsGet(avatarId: string, options?: { dotPath?: string }): Promise<Record<string, unknown>>;
  prefsSet(avatarId: string, patch: Record<string, unknown>): Promise<Record<string, unknown>>;
  homeDeconstruct(options?: {
    avatarId?: string;
    sourceDir?: string;
  }): Promise<Record<string, unknown>>;
  homeTransplant(
    targetAvatarId: string,
    slices: HomeSliceKind[],
    options?: { sourceAvatarId?: string; sourceDir?: string; force?: boolean }
  ): Promise<Record<string, unknown>>;

  avatarBatchClone(
    sourceAvatarId: string,
    count: number,
    options?: { namePrefix?: string; copyData?: boolean }
  ): Promise<Record<string, unknown>[]>;
  avatarBatchLaunch(avatarIds: string[]): Promise<Record<string, unknown>>;
  avatarBatchStop(avatarIds: string[]): Promise<Record<string, unknown>>;
  avatarBatchApplyLibrary(avatarIds: string[], templateId: string): Promise<Record<string, unknown>>;

  storageCacheList(
    avatarId: string,
    options?: { origin?: string; tabId?: string }
  ): Promise<Record<string, unknown>[]>;
  storageCachePut(
    avatarId: string,
    cacheName: string,
    url: string,
    body: string,
    options?: { status?: number; contentType?: string; tabId?: string }
  ): Promise<Record<string, unknown>>;
  storageCacheDelete(
    avatarId: string,
    cacheName: string,
    url: string,
    options?: { tabId?: string }
  ): Promise<{ deleted: boolean; cache_name: string; url: string }>;
  storageIndexeddbList(
    avatarId: string,
    options?: { origin?: string; tabId?: string }
  ): Promise<Record<string, unknown>[]>;
  networkExportHar(avatarId: string, options?: { tabId?: string }): Promise<Record<string, unknown>>;

  pagePdf(
    avatarId: string,
    options?: { landscape?: boolean; printBackground?: boolean; tabId?: string }
  ): Promise<{ pdf_base64: string; byte_len: number }>;
  pageWaitFor(
    avatarId: string,
    options?: {
      waitUntil?: 'domcontentloaded' | 'load' | 'networkidle' | 'networkalmostidle' | 'settled';
      selector?: string;
      text?: string;
      urlContains?: string;
      waitScript?: string;
      timeoutMs?: number;
      tabId?: string;
    }
  ): Promise<Record<string, unknown>>;
  pageScroll(
    avatarId: string,
    options?: {
      x?: number;
      y?: number;
      deltaX?: number;
      deltaY?: number;
      selector?: string;
      tabId?: string;
    }
  ): Promise<{ scrollX: number; scrollY: number; scrollHeight: number }>;
  pageEmulateMedia(
    avatarId: string,
    options?: {
      media?: string;
      colorScheme?: 'light' | 'dark' | 'no-preference';
      reducedMotion?: 'reduce' | 'no-preference';
      tabId?: string;
    }
  ): Promise<Record<string, unknown>>;
  pageSetDownloadDir(avatarId: string, downloadPath: string): Promise<Record<string, unknown>>;

  proxySetHostOverrides(
    avatarId: string,
    hostOverrides: Record<string, string>
  ): Promise<Record<string, unknown>>;
  proxySetBlockedHosts(avatarId: string, blockedHosts: string[]): Promise<Record<string, unknown>>;
  proxySetLatency(avatarId: string, latencyMs: number): Promise<Record<string, unknown>>;
  proxyTrafficClear(avatarId: string): Promise<{ ok: boolean; avatar_id: string; cleared: boolean }>;
  proxySetResourceBlock(
    avatarId: string,
    blockedResourceTypes: string[]
  ): Promise<Record<string, unknown>>;
  proxySetSsrfGuard(
    avatarId: string,
    blockPrivateNetworks: boolean,
    options?: { blockedCidrs?: string[] }
  ): Promise<Record<string, unknown>>;
  proxySetEasylist(
    avatarId: string,
    enabled: boolean,
    options?: { rules?: string[]; useBuiltinTrackers?: boolean }
  ): Promise<Record<string, unknown>>;
  proxySetRateLimit(
    avatarId: string,
    hostRateLimitMs: number,
    options?: { hostRateLimitBurst?: number }
  ): Promise<Record<string, unknown>>;

  pageMarkdown(
    avatarId: string,
    options?: {
      stripMode?: 'clutter' | 'shell' | 'none';
      selector?: string;
      maxBytes?: number;
      includeFrames?: boolean;
      preferContentNegotiation?: boolean;
      tabId?: string;
    }
  ): Promise<Record<string, unknown>>;
  pageSemanticTree(
    avatarId: string,
    options?: { maxBytes?: number; includeUrls?: boolean; tabId?: string }
  ): Promise<Record<string, unknown>>;
  pageState(avatarId: string, options?: { tabId?: string }): Promise<Record<string, unknown>>;
  pageStructuredData(avatarId: string, options?: { tabId?: string }): Promise<Record<string, unknown>>;
  pageMirrorCapture(
    avatarId: string,
    options?: { outDir?: string; maxAssets?: number; tabId?: string }
  ): Promise<Record<string, unknown>>;
  pageHandleDialog(
    avatarId: string,
    options?: { accept?: boolean; promptText?: string; armUpcoming?: boolean; tabId?: string }
  ): Promise<Record<string, unknown>>;
  pageWebmcpList(avatarId: string, options?: { tabId?: string }): Promise<Record<string, unknown>>;
  pageWebmcpCall(
    avatarId: string,
    toolName: string,
    toolArguments?: Record<string, unknown>,
    options?: { tabId?: string }
  ): Promise<Record<string, unknown>>;
  pageTimePump(
    avatarId: string,
    options?: { dtMs?: number; frames?: number; reseed?: number; tabId?: string }
  ): Promise<Record<string, unknown>>;

  snapshotVisualDiff(
    imageABase64: string,
    imageBBase64: string,
    options?: { avatarId?: string }
  ): Promise<Record<string, unknown>>;
  debugToggleInpageDevtools(
    avatarId: string,
    options?: { enable?: boolean; persist?: boolean; tabId?: string }
  ): Promise<Record<string, unknown>>;

  scriptRecordStart(options?: {
    avatarId?: string;
    name?: string;
    description?: string;
  }): Promise<Record<string, unknown>>;
  scriptRecordStop(options?: {
    save?: boolean;
    name?: string;
    description?: string;
  }): Promise<Record<string, unknown>>;
  scriptList(): Promise<Record<string, unknown>>;
  scriptDelete(id: string): Promise<Record<string, unknown>>;
  scriptExport(
    id: string,
    options?: { format?: 'js' | 'python'; pumenPort?: number }
  ): Promise<Record<string, unknown>>;
  scriptRun(
    id: string,
    options?: { avatarId?: string; readOnly?: boolean; stopOnError?: boolean }
  ): Promise<Record<string, unknown>>;

  gatewayEndpoints(options?: { avatarId?: string }): Promise<Record<string, unknown>>;
  systemDoctor(): Promise<Record<string, unknown>>;
  systemEnvKeys(): Promise<Record<string, unknown>>;

  fastFetch(
    url: string,
    options?: {
      mode?: 'markdown' | 'structured' | 'html' | 'raw';
      stripMode?: 'clutter' | 'shell' | 'none';
      maxBytes?: number;
      preferMarkdown?: boolean;
      userAgent?: string;
      headers?: Record<string, string>;
      proxyUrl?: string;
      blockPrivateNetworks?: boolean;
      blockedCidrs?: string[];
      easylistEnabled?: boolean;
      easylistRules?: string[];
      sessionId?: string;
      rateLimitMs?: number;
      insecureTls?: boolean;
      timeoutMs?: number;
    }
  ): Promise<Record<string, unknown>>;
  fastSessionList(): Promise<Record<string, unknown>>;
  fastSessionClear(options?: { sessionId?: string }): Promise<Record<string, unknown>>;

  bidiStatus(avatarId: string): Promise<Record<string, unknown>>;
  bidiRaw(
    avatarId: string,
    method: string,
    params?: Record<string, unknown>
  ): Promise<unknown>;
}

export default AvalokiteClient;
