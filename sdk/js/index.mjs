/**
 * @avalokite/sdk v0.0.2 — Zero-dependency JS SDK for Avalokite (观世音) Pumen HTTP API.
 * License: Apache-2.0
 */

export const SDK_VERSION = '0.0.2';
export const DEFAULT_PUMEN_URL = 'http://127.0.0.1:17890';

/**
 * Error thrown when a Pumen RPC call fails at transport or hypervisor level.
 */
export class AvalokiteError extends Error {
  /**
   * @param {string} message
   * @param {{ command?: string, status?: number, response?: unknown }} [meta]
   */
  constructor(message, meta = {}) {
    super(message);
    this.name = 'AvalokiteError';
    this.command = meta.command ?? null;
    this.status = meta.status ?? null;
    this.response = meta.response ?? null;
  }
}

/**
 * Remove keys whose values are strictly `undefined` so Pumen receives clean JSON objects.
 * @param {Record<string, unknown>} obj
 */
function compact(obj) {
  /** @type {Record<string, unknown>} */
  const out = {};
  for (const [k, v] of Object.entries(obj)) {
    if (v !== undefined) {
      out[k] = v;
    }
  }
  return out;
}

/**
 * Client for the Avalokite (观世音) loopback Pumen HTTP command bus (`POST /pumen`).
 */
export class AvalokiteClient {
  /**
   * @param {string | { baseUrl?: string, timeoutMs?: number, fetchImpl?: typeof fetch }} [options]
   */
  constructor(options = {}) {
    const normalized = typeof options === 'string' ? { baseUrl: options } : options;
    const rawBase = (normalized.baseUrl || DEFAULT_PUMEN_URL).trim().replace(/\/+$/, '');
    this.baseUrl = rawBase.endsWith('/pumen') ? rawBase.slice(0, -'/pumen'.length) : rawBase;
    this.endpoint = `${this.baseUrl}/pumen`;
    this.timeoutMs = normalized.timeoutMs ?? 30_000;
    this._fetch = normalized.fetchImpl ?? globalThis.fetch;
    if (typeof this._fetch !== 'function') {
      throw new AvalokiteError('Global fetch API is unavailable; Node.js >= 18 is required.');
    }
  }

  /**
   * Execute any raw Pumen command against `POST /pumen`.
   * @param {string} command
   * @param {Record<string, unknown>} [params]
   * @returns {Promise<any>}
   */
  async call(command, params = {}) {
    const controller = new AbortController();
    const timer =
      this.timeoutMs > 0 ? setTimeout(() => controller.abort(), this.timeoutMs) : null;

    let res;
    try {
      res = await this._fetch(this.endpoint, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ command, params }),
        signal: controller.signal,
      });
    } catch (err) {
      throw new AvalokiteError(
        `Failed to reach Avalokite Pumen endpoint ${this.endpoint}: ${err?.message || err}`,
        { command }
      );
    } finally {
      if (timer !== null) {
        clearTimeout(timer);
      }
    }

    const rawText = await res.text();
    let payload;
    try {
      payload = rawText ? JSON.parse(rawText) : null;
    } catch {
      throw new AvalokiteError(
        `Invalid JSON from Pumen endpoint (HTTP ${res.status}): ${rawText.slice(0, 200)}`,
        { command, status: res.status }
      );
    }

    if (!payload || typeof payload !== 'object') {
      throw new AvalokiteError(`Unexpected empty Pumen response (HTTP ${res.status})`, {
        command,
        status: res.status,
      });
    }

    if (!payload.ok) {
      throw new AvalokiteError(
        payload.error || `Pumen command '${command}' failed (HTTP ${res.status})`,
        { command, status: res.status, response: payload }
      );
    }

    return payload.data;
  }

  // ─── Health & Runtime ──────────────────────────────────────────────────────

  ping() {
    return this.call('ping');
  }

  runtimeStates() {
    return this.call('runtime.states');
  }

  /**
   * Resolve a Playwright-compatible CDP endpoint (`http://127.0.0.1:<port>` or `ws://...`)
   * for a currently running avatar.
   * @param {string} avatarId
   * @param {{ preferWs?: boolean }} [options]
   * @returns {Promise<string>}
   */
  async cdpEndpoint(avatarId, { preferWs = false } = {}) {
    const states = await this.runtimeStates();
    const match = Array.isArray(states)
      ? states.find((s) => s && s.avatar_id === avatarId && s.running)
      : null;
    if (!match) {
      throw new AvalokiteError(`Avatar '${avatarId}' is not running`, {
        command: 'runtime.states',
      });
    }
    if (preferWs && match.cdp_ws_url) {
      return match.cdp_ws_url;
    }
    if (match.cdp_port) {
      return `http://127.0.0.1:${match.cdp_port}`;
    }
    if (match.cdp_ws_url) {
      return match.cdp_ws_url;
    }
    throw new AvalokiteError(`Avatar '${avatarId}' has no active CDP endpoint`, {
      command: 'runtime.states',
    });
  }

  /**
   * Build the single-port loopback CDP Gateway HTTP base URL for an avatar
   * (`http://127.0.0.1:<pumen_port>/cdp/<avatarId>`), compatible with Playwright `connectOverCDP`.
   * @param {string} avatarId
   * @returns {string}
   */
  gatewayCdpUrl(avatarId) {
    return `${this.baseUrl}/cdp/${encodeURIComponent(avatarId)}`;
  }

  // ─── Avatars & Official Presets ────────────────────────────────────────────

  avatarList() {
    return this.call('avatar.list');
  }

  avatarGet(id) {
    return this.call('avatar.get', { id });
  }

  avatarUpsert(profile) {
    return this.call('avatar.upsert', { profile });
  }

  avatarDelete(id, { deleteDataDir = true } = {}) {
    return this.call('avatar.delete', { id, delete_data_dir: deleteDataDir });
  }

  avatarClone(id, { name, copyHomeFiles = true } = {}) {
    return this.call('avatar.clone', compact({ id, name, copy_home_files: copyHomeFiles }));
  }

  avatarBatchCreate(prefix, { count = 2, preset = 'bare_chromium', dojo } = {}) {
    return this.call('avatar.batch_create', compact({ prefix, count, preset, dojo }));
  }

  avatarSwapComponents(targetId, sourceId, components) {
    return this.call('avatar.swap_components', {
      target_id: targetId,
      source_id: sourceId,
      components,
    });
  }

  avatarLaunch(id) {
    return this.call('avatar.launch', { id });
  }

  avatarStop(id) {
    return this.call('avatar.stop', { id });
  }

  avatarStopAll() {
    return this.call('avatar.stop_all');
  }

  presetList() {
    return this.call('preset.list');
  }

  presetCreate(name, preset) {
    return this.call('preset.create', { name, preset });
  }

  // ─── Kernels & Browser Takeover ────────────────────────────────────────────

  kernelList() {
    return this.call('kernel.list');
  }

  kernelMatrix() {
    return this.call('kernel.matrix');
  }

  kernelInstallHint(target = 'all') {
    return this.call('kernel.install_hint', { target });
  }

  kernelInstallStart(target = 'chromium', { proxyUrl } = {}) {
    return this.call('kernel.install_start', compact({ target, proxy_url: proxyUrl }));
  }

  kernelInstallStatus({ taskId } = {}) {
    return this.call('kernel.install_status', compact({ task_id: taskId }));
  }

  kernelRegister(record) {
    return this.call('kernel.register', record);
  }

  recipeList() {
    return this.call('recipe.list');
  }

  recipeUpsert(recipe) {
    return this.call('recipe.upsert', { recipe });
  }

  recipeDelete(id) {
    return this.call('recipe.delete', { id });
  }

  recipeMobileUaPresets() {
    return this.call('recipe.mobile_ua_presets');
  }

  takeoverInspect(dir) {
    return this.call('takeover.inspect', { dir });
  }

  takeoverDiscoverProfiles() {
    return this.call('takeover.discover_profiles');
  }

  takeoverProbeBinary(path) {
    return this.call('takeover.probe_binary', { path });
  }

  takeoverLiveProbe(executablePath, { isolateEnvDirs } = {}) {
    return this.call(
      'takeover.live_probe',
      compact({
        executable_path: executablePath,
        isolate_env_dirs: isolateEnvDirs,
      })
    );
  }

  takeoverCreate({
    name,
    executablePath,
    recipeId,
    sourceProfileDir,
    copyComponents = [],
    mobileEmulation = false,
  }) {
    return this.call(
      'takeover.create',
      compact({
        name,
        executable_path: executablePath,
        recipe_id: recipeId,
        source_profile_dir: sourceProfileDir,
        copy_components: copyComponents,
        mobile_emulation: mobileEmulation,
      })
    );
  }

  // ─── Tabs, Cookies, Storage, Cache ─────────────────────────────────────────

  tabList(id) {
    return this.call('tab.list', { id });
  }

  tabOpen(id, url) {
    return this.call('tab.open', { id, url });
  }

  tabClose(id, tabId) {
    return this.call('tab.close', { id, tab_id: tabId });
  }

  tabNavigate(id, url, { tabId } = {}) {
    return this.call('tab.navigate', compact({ id, url, tab_id: tabId }));
  }

  tabActivate(avatarId, tabId) {
    return this.call('tab.activate', { avatar_id: avatarId, tab_id: tabId });
  }

  cookieList(id) {
    return this.call('cookie.list', { id });
  }

  cookieSet(id, cookieOrCookies) {
    if (Array.isArray(cookieOrCookies)) {
      return this.call('cookie.set', { id, cookies: cookieOrCookies });
    }
    return this.call('cookie.set', { id, cookie: cookieOrCookies });
  }

  cookieDelete(id, name, { domain, url } = {}) {
    return this.call('cookie.delete', compact({ id, name, domain, url }));
  }

  cookieExportNetscape(id) {
    return this.call('cookie.export_netscape', { id });
  }

  cookieImportNetscape(id, text) {
    return this.call('cookie.import_netscape', { id, text });
  }

  bookmarkList(id) {
    return this.call('bookmark.list', { id });
  }

  bookmarkAdd(id, name, url, { folder } = {}) {
    return this.call('bookmark.add', compact({ id, folder, name, url }));
  }

  bookmarkDelete(id, url) {
    return this.call('bookmark.delete', { id, url });
  }

  bookmarkMerge(id, sourceDir) {
    return this.call('bookmark.merge', { id, source_dir: sourceDir });
  }

  bookmarkExportHtml(id) {
    return this.call('bookmark.export_html', { id });
  }

  bookmarkImportHtml(id, html) {
    return this.call('bookmark.import_html', { id, html });
  }

  historyList(id, { query, limit } = {}) {
    return this.call('history.list', compact({ id, query, limit }));
  }

  extensionList(id) {
    return this.call('extension.list', { id });
  }

  extensionInspectDir(dir) {
    return this.call('extension.inspect_dir', { dir });
  }

  installExtensionArchive(avatarId, archivePath) {
    return this.call('extension.install_archive', {
      avatar_id: avatarId,
      archive_path: archivePath,
    });
  }

  libraryList({ kind } = {}) {
    return this.call('library.list', compact({ kind }));
  }

  libraryUpsert(template) {
    return this.call('library.upsert', { template });
  }

  libraryDelete(id) {
    return this.call('library.delete', { id });
  }

  libraryApply(avatarId, templateId) {
    return this.call('library.apply', { avatar_id: avatarId, template_id: templateId });
  }

  identityVerify(id, { tabId } = {}) {
    return this.call('identity.verify', compact({ id, tab_id: tabId }));
  }

  cacheClear(id) {
    return this.call('cache.clear', { id });
  }

  storageGet(id, { tabId } = {}) {
    return this.call('storage.get', compact({ id, tab_id: tabId }));
  }

  storageSet(id, key, value, { kind = 'local', tabId } = {}) {
    return this.call('storage.set', compact({ id, key, value, kind, tab_id: tabId }));
  }

  clearBrowsingData(
    avatarId,
    { clearCookies = true, clearCache = true, clearStorage = false, origin, tabId } = {}
  ) {
    return this.call(
      'storage.clear_browsing_data',
      compact({
        avatar_id: avatarId,
        clear_cookies: clearCookies,
        clear_cache: clearCache,
        clear_storage: clearStorage,
        origin,
        tab_id: tabId,
      })
    );
  }

  // ─── Agent Visual/Input & DOM Editing ──────────────────────────────────────

  screenshot(
    id,
    { format = 'png', quality, fullPage = false, autoJpegFallback, tabId } = {}
  ) {
    return this.call(
      'debug.screenshot',
      compact({
        id,
        format,
        quality,
        full_page: fullPage,
        auto_jpeg_fallback: autoJpegFallback,
        tab_id: tabId,
      })
    );
  }

  agentClick(id, x, y, { button = 'left', tabId } = {}) {
    return this.call('agent.click', compact({ id, x, y, button, tab_id: tabId }));
  }

  agentType(id, text, { tabId } = {}) {
    return this.call('agent.type', compact({ id, text, tab_id: tabId }));
  }

  agentKey(id, key, { tabId } = {}) {
    return this.call('agent.key', compact({ id, key, tab_id: tabId }));
  }

  agentDomSnapshot(id, { tabId, maxNodes } = {}) {
    return this.call('agent.dom_snapshot', compact({ id, tab_id: tabId, max_nodes: maxNodes }));
  }

  agentAct(
    id,
    target,
    action,
    { text, value, files, smooth, waitActionable, timeoutMs, tabId } = {}
  ) {
    return this.call(
      'agent.act',
      compact({
        id,
        target,
        action,
        text,
        value,
        files,
        smooth,
        wait_actionable: waitActionable,
        timeout_ms: timeoutMs,
        tab_id: tabId,
      })
    );
  }

  agentScrollWheel(avatarId, { x, y, deltaX, deltaY, smooth, tabId } = {}) {
    return this.call(
      'agent.scroll_wheel',
      compact({
        avatar_id: avatarId,
        x,
        y,
        delta_x: deltaX,
        delta_y: deltaY,
        smooth,
        tab_id: tabId,
      })
    );
  }

  evalJs(id, expression, { tabId } = {}) {
    return this.call('debug.eval', compact({ id, expression, tab_id: tabId }));
  }

  cdpRaw(id, method, params = {}, { tabId } = {}) {
    return this.call('debug.cdp_raw', compact({ id, method, params, tab_id: tabId }));
  }

  replacePage(id, html, { tabId } = {}) {
    return this.call('debug.replace_page', compact({ id, html, tab_id: tabId }));
  }

  // ─── Per-Avatar Local Micro-Proxy ──────────────────────────────────────────

  proxySeclusion(id, offline) {
    return this.call('proxy.seclusion', { id, offline: Boolean(offline) });
  }

  proxyRulesSet(id, rules) {
    return this.call('proxy.rules_set', { id, rules });
  }

  proxyTraffic(id, { limit = 50 } = {}) {
    return this.call('proxy.traffic', { id, limit });
  }

  // ─── Semantic Snapshots & Fajuan Packaging ─────────────────────────────────

  snapshotFreeze(id, { name = '快速冻结快照', includeFiles = true, notes = '' } = {}) {
    return this.call('snapshot.freeze', {
      id,
      name,
      include_files: includeFiles,
      notes,
    });
  }

  snapshotList({ avatarId } = {}) {
    return this.call('snapshot.list', compact({ avatar_id: avatarId }));
  }

  snapshotRestore(snapshotId) {
    return this.call('snapshot.restore', { snapshot_id: snapshotId });
  }

  snapshotDelete(snapshotId) {
    return this.call('snapshot.delete', { snapshot_id: snapshotId });
  }

  snapshotDiff(snapshotA, snapshotB) {
    return this.call('snapshot.diff', { snapshot_a: snapshotA, snapshot_b: snapshotB });
  }

  snapshotHotFreeze(id, { name, includeFiles } = {}) {
    return this.call(
      'snapshot.hot_freeze',
      compact({ id, name, include_files: includeFiles })
    );
  }

  snapshotHotThaw(id, { snapshotId } = {}) {
    return this.call('snapshot.hot_thaw', compact({ id, snapshot_id: snapshotId }));
  }

  packExport(id, outPath, { components = [], includeHomeFiles = true, password } = {}) {
    return this.call(
      'pack.export',
      compact({
        id,
        out_path: outPath,
        components,
        include_home_files: includeHomeFiles,
        password,
      })
    );
  }

  packImport(packPath, { password, intoAvatarId } = {}) {
    return this.call(
      'pack.import',
      compact({
        pack_path: packPath,
        password,
        into_avatar_id: intoAvatarId,
      })
    );
  }

  // ─── Protocol Routing, Windows, Schedules, Journal ─────────────────────────

  routeList() {
    return this.call('route.list');
  }

  routeUpsert(rule) {
    return this.call('route.upsert', rule);
  }

  routeDelete(id) {
    return this.call('route.delete', { id });
  }

  dispatchUrl(url, { avatarId } = {}) {
    return this.call('route.dispatch', compact({ url, avatar_id: avatarId }));
  }

  routePendingList() {
    return this.call('route.pending_list');
  }

  routeResolvePending(
    pendingId,
    { avatarId, rememberHostRule = false, dismiss = false } = {}
  ) {
    return this.call(
      'route.resolve_pending',
      compact({
        pending_id: pendingId,
        avatar_id: avatarId,
        remember_host_rule: rememberHostRule,
        dismiss,
      })
    );
  }

  protocolStatus(scheme) {
    return this.call('protocol.status', { scheme });
  }

  protocolRegister(scheme, { cliPath } = {}) {
    return this.call('protocol.register', compact({ scheme, cli_path: cliPath }));
  }

  protocolUnregister(scheme) {
    return this.call('protocol.unregister', { scheme });
  }

  windowList() {
    return this.call('window.list');
  }

  windowArrange(mode = 'tile', { avatarIds } = {}) {
    return this.call('window.arrange', compact({ mode, avatar_ids: avatarIds }));
  }

  scheduleList() {
    return this.call('schedule.list');
  }

  scheduleUpsert(rule) {
    return this.call('schedule.upsert', rule);
  }

  scheduleDelete(id) {
    return this.call('schedule.delete', { id });
  }

  journalList({ limit = 100 } = {}) {
    return this.call('journal.list', { limit });
  }

  // ─── Low-Level Process & Memory Inspection ─────────────────────────────────

  debugProcs(id) {
    return this.call('debug.procs', { id });
  }

  debugSuspend(id) {
    return this.call('debug.suspend', { id });
  }

  debugResume(id) {
    return this.call('debug.resume', { id });
  }

  debugModules(id, { pid } = {}) {
    return this.call('debug.modules', compact({ id, pid }));
  }

  debugMemoryMap(id, { pid, limit = 64 } = {}) {
    return this.call('debug.memory_map', compact({ id, pid, limit }));
  }

  debugReadMemory(id, address, { pid, size = 256 } = {}) {
    return this.call('debug.read_memory', compact({ id, address, pid, size }));
  }

  debugSearchMemory(id, query, { pid, hexMode = false, maxMatches = 32 } = {}) {
    return this.call(
      'debug.search_memory',
      compact({ id, pid, query, hex_mode: hexMode, max_matches: maxMatches })
    );
  }

  debugMetrics(avatarId) {
    return this.call('debug.metrics', { avatar_id: avatarId });
  }

  debugExtractStrings(avatarId, { pid, minLen = 6, maxResults = 100 } = {}) {
    return this.call(
      'debug.extract_strings',
      compact({ avatar_id: avatarId, pid, min_len: minLen, max_results: maxResults })
    );
  }

  // ─── Offline Preferences Surgery & Home Deconstruction / Transplant ────────

  prefsGet(avatarId, { dotPath } = {}) {
    return this.call('prefs.get', compact({ avatar_id: avatarId, dot_path: dotPath }));
  }

  prefsSet(avatarId, patch) {
    return this.call('prefs.set', { avatar_id: avatarId, patch });
  }

  homeDeconstruct({ avatarId, sourceDir } = {}) {
    return this.call('home.deconstruct', compact({ avatar_id: avatarId, source_dir: sourceDir }));
  }

  homeTransplant(targetAvatarId, slices, { sourceAvatarId, sourceDir, force } = {}) {
    return this.call(
      'home.transplant',
      compact({
        source_avatar_id: sourceAvatarId,
        source_dir: sourceDir,
        target_avatar_id: targetAvatarId,
        slices,
        force,
      })
    );
  }

  // ─── Batch Avatar Orchestration ────────────────────────────────────────────

  avatarBatchClone(sourceAvatarId, count, { namePrefix, copyData = true } = {}) {
    return this.call(
      'avatar.batch_clone',
      compact({
        source_avatar_id: sourceAvatarId,
        count,
        name_prefix: namePrefix,
        copy_data: copyData,
      })
    );
  }

  avatarBatchLaunch(avatarIds) {
    return this.call('avatar.batch_launch', { avatar_ids: avatarIds });
  }

  avatarBatchStop(avatarIds) {
    return this.call('avatar.batch_stop', { avatar_ids: avatarIds });
  }

  avatarBatchApplyLibrary(avatarIds, templateId) {
    return this.call('avatar.batch_apply_library', {
      avatar_ids: avatarIds,
      template_id: templateId,
    });
  }

  // ─── Live Cache Storage, IndexedDB, HAR & Page Super-Controls ──────────────

  storageCacheList(avatarId, { origin, tabId } = {}) {
    return this.call(
      'storage.cache_list',
      compact({ avatar_id: avatarId, origin, tab_id: tabId })
    );
  }

  storageCachePut(
    avatarId,
    cacheName,
    url,
    body,
    { status = 200, contentType = 'text/plain; charset=utf-8', tabId } = {}
  ) {
    return this.call(
      'storage.cache_put',
      compact({
        avatar_id: avatarId,
        cache_name: cacheName,
        url,
        status,
        content_type: contentType,
        body,
        tab_id: tabId,
      })
    );
  }

  storageCacheDelete(avatarId, cacheName, url, { tabId } = {}) {
    return this.call(
      'storage.cache_delete',
      compact({ avatar_id: avatarId, cache_name: cacheName, url, tab_id: tabId })
    );
  }

  storageIndexeddbList(avatarId, { origin, tabId } = {}) {
    return this.call(
      'storage.indexeddb_list',
      compact({ avatar_id: avatarId, origin, tab_id: tabId })
    );
  }

  networkExportHar(avatarId, { tabId } = {}) {
    return this.call('network.export_har', compact({ avatar_id: avatarId, tab_id: tabId }));
  }

  pagePdf(avatarId, { landscape = false, printBackground = true, tabId } = {}) {
    return this.call(
      'page.pdf',
      compact({
        avatar_id: avatarId,
        landscape,
        print_background: printBackground,
        tab_id: tabId,
      })
    );
  }

  pageWaitFor(
    avatarId,
    { waitUntil, selector, text, urlContains, waitScript, timeoutMs = 5000, tabId } = {}
  ) {
    return this.call(
      'page.wait_for',
      compact({
        avatar_id: avatarId,
        wait_until: waitUntil,
        selector,
        text,
        url_contains: urlContains,
        wait_script: waitScript,
        timeout_ms: timeoutMs,
        tab_id: tabId,
      })
    );
  }

  pageScroll(avatarId, { x, y, deltaX, deltaY, selector, tabId } = {}) {
    return this.call(
      'page.scroll',
      compact({
        avatar_id: avatarId,
        x,
        y,
        delta_x: deltaX,
        delta_y: deltaY,
        selector,
        tab_id: tabId,
      })
    );
  }

  pageEmulateMedia(avatarId, { media, colorScheme, reducedMotion, tabId } = {}) {
    return this.call(
      'page.emulate_media',
      compact({
        avatar_id: avatarId,
        media,
        color_scheme: colorScheme,
        reduced_motion: reducedMotion,
        tab_id: tabId,
      })
    );
  }

  pageSetDownloadDir(avatarId, downloadPath) {
    return this.call('page.set_download_dir', {
      avatar_id: avatarId,
      download_path: downloadPath,
    });
  }

  // ─── Per-Avatar Virtual Hosts, Host Blocklist, Latency & Traffic Clear ─────

  proxySetHostOverrides(avatarId, hostOverrides) {
    return this.call('proxy.set_host_overrides', {
      avatar_id: avatarId,
      host_overrides: hostOverrides,
    });
  }

  proxySetBlockedHosts(avatarId, blockedHosts) {
    return this.call('proxy.set_blocked_hosts', {
      avatar_id: avatarId,
      blocked_hosts: blockedHosts,
    });
  }

  proxySetLatency(avatarId, latencyMs) {
    return this.call('proxy.set_latency', {
      avatar_id: avatarId,
      latency_ms: latencyMs,
    });
  }

  proxyTrafficClear(avatarId) {
    return this.call('proxy.traffic_clear', { avatar_id: avatarId });
  }

  proxySetResourceBlock(avatarId, blockedResourceTypes) {
    return this.call('proxy.set_resource_block', {
      avatar_id: avatarId,
      blocked_resource_types: blockedResourceTypes,
    });
  }

  proxySetSsrfGuard(avatarId, blockPrivateNetworks, { blockedCidrs } = {}) {
    return this.call(
      'proxy.set_ssrf_guard',
      compact({
        avatar_id: avatarId,
        block_private_networks: Boolean(blockPrivateNetworks),
        blocked_cidrs: blockedCidrs,
      })
    );
  }

  proxySetEasylist(avatarId, enabled, { rules, useBuiltinTrackers } = {}) {
    return this.call(
      'proxy.set_easylist',
      compact({
        avatar_id: avatarId,
        enabled: Boolean(enabled),
        rules,
        use_builtin_trackers: useBuiltinTrackers,
      })
    );
  }

  proxySetRateLimit(avatarId, hostRateLimitMs, { hostRateLimitBurst } = {}) {
    return this.call(
      'proxy.set_rate_limit',
      compact({
        avatar_id: avatarId,
        host_rate_limit_ms: hostRateLimitMs,
        host_rate_limit_burst: hostRateLimitBurst,
      })
    );
  }

  // ─── AI Extraction, Forensic Mirror, WebMCP, Dialogs, Time Freeze & Visual Diff

  pageMarkdown(
    avatarId,
    { stripMode, selector, maxBytes, includeFrames, preferContentNegotiation, tabId } = {}
  ) {
    return this.call(
      'page.markdown',
      compact({
        avatar_id: avatarId,
        strip_mode: stripMode,
        selector,
        max_bytes: maxBytes,
        include_frames: includeFrames,
        prefer_content_negotiation: preferContentNegotiation,
        tab_id: tabId,
      })
    );
  }

  pageSemanticTree(avatarId, { maxBytes, includeUrls, tabId } = {}) {
    return this.call(
      'page.semantic_tree',
      compact({
        avatar_id: avatarId,
        max_bytes: maxBytes,
        include_urls: includeUrls,
        tab_id: tabId,
      })
    );
  }

  pageState(avatarId, { tabId } = {}) {
    return this.call('page.state', compact({ avatar_id: avatarId, tab_id: tabId }));
  }

  pageStructuredData(avatarId, { tabId } = {}) {
    return this.call('page.structured_data', compact({ avatar_id: avatarId, tab_id: tabId }));
  }

  pageMirrorCapture(avatarId, { outDir, maxAssets, tabId } = {}) {
    return this.call(
      'page.mirror_capture',
      compact({
        avatar_id: avatarId,
        out_dir: outDir,
        max_assets: maxAssets,
        tab_id: tabId,
      })
    );
  }

  pageHandleDialog(avatarId, { accept, promptText, armUpcoming, tabId } = {}) {
    return this.call(
      'page.handle_dialog',
      compact({
        avatar_id: avatarId,
        accept,
        prompt_text: promptText,
        arm_upcoming: armUpcoming,
        tab_id: tabId,
      })
    );
  }

  pageWebmcpList(avatarId, { tabId } = {}) {
    return this.call('page.webmcp_list', compact({ avatar_id: avatarId, tab_id: tabId }));
  }

  pageWebmcpCall(avatarId, toolName, toolArguments = {}, { tabId } = {}) {
    return this.call(
      'page.webmcp_call',
      compact({
        avatar_id: avatarId,
        tool_name: toolName,
        arguments: toolArguments,
        tab_id: tabId,
      })
    );
  }

  pageTimePump(avatarId, { dtMs, frames, reseed, tabId } = {}) {
    return this.call(
      'page.time_pump',
      compact({
        avatar_id: avatarId,
        dt_ms: dtMs,
        frames,
        reseed,
        tab_id: tabId,
      })
    );
  }

  snapshotVisualDiff(imageABase64, imageBBase64, { avatarId } = {}) {
    return this.call(
      'snapshot.visual_diff',
      compact({
        avatar_id: avatarId,
        image_a_base64: imageABase64,
        image_b_base64: imageBBase64,
      })
    );
  }

  debugToggleInpageDevtools(avatarId, { enable, persist, tabId } = {}) {
    return this.call(
      'debug.toggle_inpage_devtools',
      compact({
        avatar_id: avatarId,
        enable,
        persist,
        tab_id: tabId,
      })
    );
  }

  // ─── Action Recorder, Deterministic Replay, CDP Gateway & System Doctor ────

  scriptRecordStart({ avatarId, name, description } = {}) {
    return this.call(
      'script.record_start',
      compact({
        avatar_id: avatarId,
        name,
        description,
      })
    );
  }

  scriptRecordStop({ save, name, description } = {}) {
    return this.call(
      'script.record_stop',
      compact({
        save,
        name,
        description,
      })
    );
  }

  scriptList() {
    return this.call('script.list');
  }

  scriptDelete(id) {
    return this.call('script.delete', { id });
  }

  scriptExport(id, { format, pumenPort } = {}) {
    return this.call(
      'script.export',
      compact({
        id,
        format,
        pumen_port: pumenPort,
      })
    );
  }

  scriptRun(id, { avatarId, readOnly, stopOnError } = {}) {
    return this.call(
      'script.run',
      compact({
        id,
        avatar_id: avatarId,
        read_only: readOnly,
        stop_on_error: stopOnError,
      })
    );
  }

  gatewayEndpoints({ avatarId } = {}) {
    return this.call('gateway.endpoints', compact({ avatar_id: avatarId }));
  }

  systemDoctor() {
    return this.call('system.doctor');
  }

  systemEnvKeys() {
    return this.call('system.env_keys');
  }

  // ─── Fast Browserless Fetch & WebDriver BiDi ───────────────────────────────

  fastFetch(
    url,
    {
      mode,
      stripMode,
      maxBytes,
      preferMarkdown,
      userAgent,
      headers,
      proxyUrl,
      blockPrivateNetworks,
      blockedCidrs,
      easylistEnabled,
      easylistRules,
      sessionId,
      rateLimitMs,
      insecureTls,
      timeoutMs,
    } = {}
  ) {
    return this.call(
      'fast.fetch',
      compact({
        url,
        mode,
        strip_mode: stripMode,
        max_bytes: maxBytes,
        prefer_markdown: preferMarkdown,
        user_agent: userAgent,
        headers,
        proxy_url: proxyUrl,
        block_private_networks: blockPrivateNetworks,
        blocked_cidrs: blockedCidrs,
        easylist_enabled: easylistEnabled,
        easylist_rules: easylistRules,
        session_id: sessionId,
        rate_limit_ms: rateLimitMs,
        insecure_tls: insecureTls,
        timeout_ms: timeoutMs,
      })
    );
  }

  fastSessionList() {
    return this.call('fast.session_list');
  }

  fastSessionClear({ sessionId } = {}) {
    return this.call('fast.session_clear', compact({ session_id: sessionId }));
  }

  bidiStatus(avatarId) {
    return this.call('bidi.status', { avatar_id: avatarId });
  }

  bidiRaw(avatarId, method, params) {
    return this.call('bidi.raw', compact({ avatar_id: avatarId, method, params }));
  }
}

export default AvalokiteClient;
