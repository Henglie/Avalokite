import assert from 'node:assert/strict';
import http from 'node:http';
import { AvalokiteClient, AvalokiteError, SDK_VERSION } from './index.mjs';

async function runStubTests() {
  /** @type {Array<{ command: string, params: Record<string, unknown> }>} */
  const recorded = [];

  const server = http.createServer((req, res) => {
    if (req.method !== 'POST' || req.url !== '/pumen') {
      res.writeHead(404, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ ok: false, error: 'not found' }));
      return;
    }
    let body = '';
    req.setEncoding('utf8');
    req.on('data', (chunk) => {
      body += chunk;
    });
    req.on('end', () => {
      const env = JSON.parse(body);
      recorded.push(env);

      if (env.command === 'force.error') {
        res.writeHead(400, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ ok: false, error: 'permission denied: test' }));
        return;
      }

      if (env.command === 'ping') {
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(
          JSON.stringify({
            ok: true,
            data: { app: 'Avalokite', name_zh: '观世音', version: SDK_VERSION },
          })
        );
        return;
      }

      if (env.command === 'runtime.states') {
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(
          JSON.stringify({
            ok: true,
            data: [
              {
                avatar_id: 'av-1',
                running: true,
                suspended: false,
                pid: 4242,
                cdp_port: 9222,
                cdp_ws_url: 'ws://127.0.0.1:9222/devtools/browser/test',
              },
            ],
          })
        );
        return;
      }

      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(
        JSON.stringify({
          ok: true,
          data: { echoed_command: env.command, echoed_params: env.params },
        })
      );
    });
  });

  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const addr = server.address();
  assert.ok(addr && typeof addr === 'object');
  const baseUrl = `http://127.0.0.1:${addr.port}`;

  try {
    const client = new AvalokiteClient({ baseUrl });

    // 1. Ping
    const ping = await client.ping();
    assert.equal(ping.app, 'Avalokite');
    assert.equal(ping.version, SDK_VERSION);

    // 2. Avatars & presets
    await client.avatarList();
    await client.presetList();
    await client.presetCreate('Agent-JS', 'agent_headed');
    await client.avatarLaunch('av-1');
    await client.avatarStop('av-1');
    await client.avatarClone('av-1', { name: 'Clone-1', copyHomeFiles: false });

    // 3. CDP endpoint resolution
    const httpCdp = await client.cdpEndpoint('av-1');
    assert.equal(httpCdp, 'http://127.0.0.1:9222');
    const wsCdp = await client.cdpEndpoint('av-1', { preferWs: true });
    assert.equal(wsCdp, 'ws://127.0.0.1:9222/devtools/browser/test');
    await assert.rejects(() => client.cdpEndpoint('missing-av'), AvalokiteError);
    assert.equal(client.gatewayCdpUrl('av-1'), `${baseUrl}/cdp/av-1`);

    // 4. Tabs, cookies, storage
    await client.tabList('av-1');
    await client.tabOpen('av-1', 'https://example.com');
    await client.tabNavigate('av-1', 'https://example.org', { tabId: 't-1' });
    await client.cookieList('av-1');
    await client.cookieSet('av-1', { name: 'sid', value: 'abc', domain: '.example.com' });
    await client.cookieSet('av-1', [{ name: 'k', value: 'v', domain: '.example.com' }]);
    await client.storageGet('av-1');
    await client.storageSet('av-1', 'theme', 'dark', { kind: 'local' });

    // 5. Visual / Agent / JS / Replace page
    await client.screenshot('av-1', { format: 'png', fullPage: true });
    await client.agentClick('av-1', 120, 240, { button: 'left' });
    await client.agentType('av-1', 'avalokite');
    await client.agentKey('av-1', 'Enter');
    await client.evalJs('av-1', 'document.title');
    await client.replacePage('av-1', '<h1>Replaced</h1>');

    // 6. Proxy, Snapshots, Pack, Takeover, Dispatch, Debug
    await client.proxySeclusion('av-1', true);
    await client.proxyRulesSet('av-1', [{ name: 'ua', url_pattern: '*' }]);
    await client.proxyTraffic('av-1', { limit: 25 });
    await client.snapshotFreeze('av-1', { name: 'snap-1', includeFiles: false });
    await client.snapshotRestore('snap-id-1');
    await client.packExport('av-1', 'out.avpack', { password: 'pw' });
    await client.packImport('out.avpack', { password: 'pw', intoAvatarId: 'av-2' });
    await client.takeoverInspect('C:\\Temp\\Profile');
    await client.takeoverCreate({
      name: 'Edge-1',
      executablePath: 'C:\\Edge\\msedge.exe',
      recipeId: 'edge-installed',
      mobileEmulation: true,
    });
    await client.dispatchUrl('https://example.org/s/demo', { avatarId: 'av-1' });
    await client.debugProcs('av-1');
    await client.debugSuspend('av-1');
    await client.debugResume('av-1');
    await client.debugModules('av-1', { pid: 4242 });
    await client.debugMemoryMap('av-1', { pid: 4242, limit: 32 });
    await client.debugSearchMemory('av-1', 'AVK', { pid: 4242, hexMode: false, maxMatches: 16 });

    // 6b. Wave 2 deep hypervisor methods
    await client.bookmarkList('av-1');
    await client.bookmarkAdd('av-1', 'Rust', 'https://www.rust-lang.org/', { folder: 'bookmark_bar/Dev' });
    await client.bookmarkDelete('av-1', 'https://www.rust-lang.org/');
    await client.bookmarkMerge('av-1', 'C:\\Temp\\OtherProfile');
    await client.bookmarkExportHtml('av-1');
    await client.bookmarkImportHtml('av-1', '<!DOCTYPE NETSCAPE-Bookmark-file-1>');
    await client.historyList('av-1', { query: 'example', limit: 50 });
    await client.extensionList('av-1');
    await client.extensionInspectDir('C:\\Temp\\Ext');
    await client.cookieExportNetscape('av-1');
    await client.cookieImportNetscape('av-1', '.example.com\tTRUE\t/\tFALSE\t0\tk\tv\n');
    await client.libraryList({ kind: 'identity' });
    await client.libraryUpsert({ id: 'tpl:custom:1', kind: 'identity', name: 'Custom', payload: {} });
    await client.libraryDelete('tpl:custom:1');
    await client.libraryApply('av-1', 'tpl:id:win11-chrome');
    await client.kernelInstallStart('chromium', { proxyUrl: 'http://127.0.0.1:10808' });
    await client.kernelInstallStatus({ taskId: 'task-1' });
    await client.takeoverDiscoverProfiles();
    await client.identityVerify('av-1');
    await client.agentDomSnapshot('av-1', { maxNodes: 80 });
    await client.agentAct('av-1', 'e1', 'type', { text: 'hello' });
    await client.snapshotDiff('snap-a', 'snap-b');
    await client.snapshotHotFreeze('av-1', { name: 'hot-1', includeFiles: false });
    await client.snapshotHotThaw('av-1', { snapshotId: 'snap-1' });
    await client.routePendingList();
    await client.routeResolvePending('pend-1', { avatarId: 'av-1', rememberHostRule: true });

    // 6c. Wave 3 deep hypervisor methods (24 new Pumen commands)
    await client.prefsGet('av-1', { dotPath: 'browser.show_home_button' });
    await client.prefsSet('av-1', { homepage: 'https://avalokite.local/', do_not_track: true });
    await client.homeDeconstruct({ avatarId: 'av-1' });
    await client.homeTransplant('av-2', ['bookmarks', 'preferences'], { sourceAvatarId: 'av-1' });
    await client.avatarBatchClone('av-1', 2, { namePrefix: 'BatchClone', copyData: true });
    await client.avatarBatchLaunch(['av-1', 'av-2']);
    await client.avatarBatchStop(['av-1', 'av-2']);
    await client.avatarBatchApplyLibrary(['av-1', 'av-2'], 'tpl:rewrite:disable-cache');
    await client.storageCacheList('av-1', { origin: 'http://127.0.0.1:8080' });
    await client.storageCachePut('av-1', 'c1', 'http://127.0.0.1:8080/a', '{"ok":true}', {
      status: 200,
      contentType: 'application/json',
    });
    await client.storageCacheDelete('av-1', 'c1', 'http://127.0.0.1:8080/a');
    await client.storageIndexeddbList('av-1', { origin: 'http://127.0.0.1:8080' });
    await client.networkExportHar('av-1');
    await client.pagePdf('av-1', { landscape: true, printBackground: true });
    await client.pageWaitFor('av-1', { selector: '#ready', text: 'OK', timeoutMs: 3000 });
    await client.pageScroll('av-1', { y: 400 });
    await client.pageEmulateMedia('av-1', { media: 'print', colorScheme: 'dark', reducedMotion: 'reduce' });
    await client.pageSetDownloadDir('av-1', 'C:\\Temp\\Downloads');
    await client.proxySetHostOverrides('av-1', { 'virtual.avk.local': '127.0.0.1:9000' });
    await client.proxySetBlockedHosts('av-1', ['*.ads.invalid']);
    await client.proxySetLatency('av-1', 150);
    await client.proxyTrafficClear('av-1');
    await client.debugMetrics('av-1');
    await client.debugExtractStrings('av-1', { pid: 4242, minLen: 8, maxResults: 50 });

    // 6d. CRX/ZIP extension archive install + granular browsing data clear
    await client.installExtensionArchive('av-1', 'C:\\Temp\\demo.crx');
    await client.clearBrowsingData('av-1', {
      clearCookies: true,
      clearCache: true,
      clearStorage: true,
      origin: 'http://127.0.0.1:8080',
    });

    // 6e. Universal browser takeover prober + custom recipe CRUD + mobile UA presets
    await client.takeoverProbeBinary('C:\\Browsers\\360se.exe');
    await client.takeoverLiveProbe('C:\\Browsers\\chrome.exe', { isolateEnvDirs: true });
    await client.recipeUpsert({
      id: 'custom:my-browser',
      name: 'My Portable Browser',
      kernel_kind: 'external_chromium',
    });
    await client.recipeDelete('custom:my-browser');
    await client.recipeMobileUaPresets();

    // 6f. Wave 4 methods (22 new Pumen commands)
    await client.pageMarkdown('av-1', {
      stripMode: 'clutter',
      selector: 'main',
      maxBytes: 16384,
      includeFrames: true,
      preferContentNegotiation: true,
    });
    await client.pageStructuredData('av-1');
    await client.pageMirrorCapture('av-1', { outDir: 'C:\\Temp\\mirror', maxAssets: 32 });
    await client.pageHandleDialog('av-1', { accept: true, promptText: 'ok', armUpcoming: true });
    await client.pageWebmcpList('av-1');
    await client.pageWebmcpCall('av-1', 'search', { q: 'avalokite' });
    await client.pageTimePump('av-1', { dtMs: 16, frames: 3, reseed: 7 });
    await client.tabActivate('av-1', 't-2');
    await client.agentScrollWheel('av-1', { x: 200, y: 200, deltaY: 300, smooth: true });
    await client.snapshotVisualDiff('QUFB', 'QkJC', { avatarId: 'av-1' });
    await client.debugToggleInpageDevtools('av-1', { enable: true, persist: true });
    await client.proxySetResourceBlock('av-1', ['image', 'font']);
    await client.proxySetSsrfGuard('av-1', true, { blockedCidrs: ['10.0.0.0/8'] });
    await client.scriptRecordStart({ avatarId: 'av-1', name: 'demo', description: 'desc' });
    await client.scriptRecordStop({ save: true, name: 'demo' });
    await client.scriptList();
    await client.scriptDelete('scr-1');
    await client.scriptExport('scr-1', { format: 'python', pumenPort: 17890 });
    await client.scriptRun('scr-1', { avatarId: 'av-1', readOnly: true, stopOnError: true });
    await client.gatewayEndpoints({ avatarId: 'av-1' });
    await client.systemDoctor();
    await client.systemEnvKeys();

    // 6g. Route-A methods (9 new Pumen commands)
    await client.pageSemanticTree('av-1', { maxBytes: 16384, includeUrls: true, tabId: 't-1' });
    await client.pageState('av-1', { tabId: 't-1' });
    await client.fastFetch('https://example.org/article', {
      mode: 'markdown',
      stripMode: 'clutter',
      maxBytes: 32768,
      preferMarkdown: true,
      userAgent: 'AvalokiteBot/0.0.2',
      headers: { Accept: 'text/markdown' },
      proxyUrl: 'http://127.0.0.1:8080',
      blockPrivateNetworks: true,
      blockedCidrs: ['10.0.0.0/8'],
      easylistEnabled: true,
      easylistRules: ['||ads.example.org^'],
      sessionId: 'sess-1',
      rateLimitMs: 200,
      insecureTls: false,
      timeoutMs: 8000,
    });
    await client.fastSessionList();
    await client.fastSessionClear({ sessionId: 'sess-1' });
    await client.proxySetEasylist('av-1', true, {
      rules: ['||ads.example.org^'],
      useBuiltinTrackers: true,
    });
    await client.proxySetRateLimit('av-1', 250, { hostRateLimitBurst: 4 });
    await client.bidiStatus('av-1');
    await client.bidiRaw('av-1', 'browsingContext.getTree', { maxDepth: 2 });

    // 7. Verify exact envelopes
    const byCmd = (name) => recorded.find((r) => r.command === name);
    assert.deepEqual(byCmd('preset.create')?.params, {
      name: 'Agent-JS',
      preset: 'agent_headed',
    });
    assert.deepEqual(byCmd('agent.click')?.params, {
      id: 'av-1',
      x: 120,
      y: 240,
      button: 'left',
    });
    assert.deepEqual(byCmd('debug.eval')?.params, {
      id: 'av-1',
      expression: 'document.title',
    });
    assert.deepEqual(byCmd('proxy.seclusion')?.params, {
      id: 'av-1',
      offline: true,
    });
    assert.deepEqual(byCmd('pack.export')?.params, {
      id: 'av-1',
      out_path: 'out.avpack',
      components: [],
      include_home_files: true,
      password: 'pw',
    });
    assert.deepEqual(byCmd('takeover.create')?.params, {
      name: 'Edge-1',
      executable_path: 'C:\\Edge\\msedge.exe',
      recipe_id: 'edge-installed',
      copy_components: [],
      mobile_emulation: true,
    });
    assert.deepEqual(byCmd('debug.memory_map')?.params, {
      id: 'av-1',
      pid: 4242,
      limit: 32,
    });
    assert.deepEqual(byCmd('debug.search_memory')?.params, {
      id: 'av-1',
      pid: 4242,
      query: 'AVK',
      hex_mode: false,
      max_matches: 16,
    });
    assert.deepEqual(byCmd('library.apply')?.params, {
      avatar_id: 'av-1',
      template_id: 'tpl:id:win11-chrome',
    });
    assert.deepEqual(byCmd('agent.act')?.params, {
      id: 'av-1',
      target: 'e1',
      action: 'type',
      text: 'hello',
    });
    assert.deepEqual(byCmd('route.resolve_pending')?.params, {
      pending_id: 'pend-1',
      avatar_id: 'av-1',
      remember_host_rule: true,
      dismiss: false,
    });
    assert.deepEqual(byCmd('prefs.get')?.params, {
      avatar_id: 'av-1',
      dot_path: 'browser.show_home_button',
    });
    assert.deepEqual(byCmd('home.transplant')?.params, {
      source_avatar_id: 'av-1',
      target_avatar_id: 'av-2',
      slices: ['bookmarks', 'preferences'],
    });
    assert.deepEqual(byCmd('avatar.batch_clone')?.params, {
      source_avatar_id: 'av-1',
      count: 2,
      name_prefix: 'BatchClone',
      copy_data: true,
    });
    assert.deepEqual(byCmd('storage.cache_put')?.params, {
      avatar_id: 'av-1',
      cache_name: 'c1',
      url: 'http://127.0.0.1:8080/a',
      status: 200,
      content_type: 'application/json',
      body: '{"ok":true}',
    });
    assert.deepEqual(byCmd('page.pdf')?.params, {
      avatar_id: 'av-1',
      landscape: true,
      print_background: true,
    });
    assert.deepEqual(byCmd('proxy.set_host_overrides')?.params, {
      avatar_id: 'av-1',
      host_overrides: { 'virtual.avk.local': '127.0.0.1:9000' },
    });
    assert.deepEqual(byCmd('debug.extract_strings')?.params, {
      avatar_id: 'av-1',
      pid: 4242,
      min_len: 8,
      max_results: 50,
    });
    assert.deepEqual(byCmd('extension.install_archive')?.params, {
      avatar_id: 'av-1',
      archive_path: 'C:\\Temp\\demo.crx',
    });
    assert.deepEqual(byCmd('storage.clear_browsing_data')?.params, {
      avatar_id: 'av-1',
      clear_cookies: true,
      clear_cache: true,
      clear_storage: true,
      origin: 'http://127.0.0.1:8080',
    });
    assert.deepEqual(byCmd('takeover.probe_binary')?.params, {
      path: 'C:\\Browsers\\360se.exe',
    });
    assert.deepEqual(byCmd('takeover.live_probe')?.params, {
      executable_path: 'C:\\Browsers\\chrome.exe',
      isolate_env_dirs: true,
    });
    assert.deepEqual(byCmd('recipe.upsert')?.params, {
      recipe: {
        id: 'custom:my-browser',
        name: 'My Portable Browser',
        kernel_kind: 'external_chromium',
      },
    });
    assert.deepEqual(byCmd('recipe.delete')?.params, {
      id: 'custom:my-browser',
    });
    assert.deepEqual(byCmd('recipe.mobile_ua_presets')?.params, {});
    assert.deepEqual(byCmd('page.markdown')?.params, {
      avatar_id: 'av-1',
      strip_mode: 'clutter',
      selector: 'main',
      max_bytes: 16384,
      include_frames: true,
      prefer_content_negotiation: true,
    });
    assert.deepEqual(byCmd('tab.activate')?.params, {
      avatar_id: 'av-1',
      tab_id: 't-2',
    });
    assert.deepEqual(byCmd('agent.scroll_wheel')?.params, {
      avatar_id: 'av-1',
      x: 200,
      y: 200,
      delta_y: 300,
      smooth: true,
    });
    assert.deepEqual(byCmd('snapshot.visual_diff')?.params, {
      avatar_id: 'av-1',
      image_a_base64: 'QUFB',
      image_b_base64: 'QkJC',
    });
    assert.deepEqual(byCmd('proxy.set_resource_block')?.params, {
      avatar_id: 'av-1',
      blocked_resource_types: ['image', 'font'],
    });
    assert.deepEqual(byCmd('proxy.set_ssrf_guard')?.params, {
      avatar_id: 'av-1',
      block_private_networks: true,
      blocked_cidrs: ['10.0.0.0/8'],
    });
    assert.deepEqual(byCmd('script.export')?.params, {
      id: 'scr-1',
      format: 'python',
      pumen_port: 17890,
    });
    assert.deepEqual(byCmd('script.run')?.params, {
      id: 'scr-1',
      avatar_id: 'av-1',
      read_only: true,
      stop_on_error: true,
    });
    assert.deepEqual(byCmd('gateway.endpoints')?.params, { avatar_id: 'av-1' });
    assert.deepEqual(byCmd('system.doctor')?.params, {});
    assert.deepEqual(byCmd('system.env_keys')?.params, {});
    assert.deepEqual(byCmd('page.semantic_tree')?.params, {
      avatar_id: 'av-1',
      max_bytes: 16384,
      include_urls: true,
      tab_id: 't-1',
    });
    assert.deepEqual(byCmd('page.state')?.params, {
      avatar_id: 'av-1',
      tab_id: 't-1',
    });
    assert.deepEqual(byCmd('fast.fetch')?.params, {
      url: 'https://example.org/article',
      mode: 'markdown',
      strip_mode: 'clutter',
      max_bytes: 32768,
      prefer_markdown: true,
      user_agent: 'AvalokiteBot/0.0.2',
      headers: { Accept: 'text/markdown' },
      proxy_url: 'http://127.0.0.1:8080',
      block_private_networks: true,
      blocked_cidrs: ['10.0.0.0/8'],
      easylist_enabled: true,
      easylist_rules: ['||ads.example.org^'],
      session_id: 'sess-1',
      rate_limit_ms: 200,
      insecure_tls: false,
      timeout_ms: 8000,
    });
    assert.deepEqual(byCmd('fast.session_list')?.params, {});
    assert.deepEqual(byCmd('fast.session_clear')?.params, { session_id: 'sess-1' });
    assert.deepEqual(byCmd('proxy.set_easylist')?.params, {
      avatar_id: 'av-1',
      enabled: true,
      rules: ['||ads.example.org^'],
      use_builtin_trackers: true,
    });
    assert.deepEqual(byCmd('proxy.set_rate_limit')?.params, {
      avatar_id: 'av-1',
      host_rate_limit_ms: 250,
      host_rate_limit_burst: 4,
    });
    assert.deepEqual(byCmd('bidi.status')?.params, { avatar_id: 'av-1' });
    assert.deepEqual(byCmd('bidi.raw')?.params, {
      avatar_id: 'av-1',
      method: 'browsingContext.getTree',
      params: { maxDepth: 2 },
    });
    assert.equal(recorded.length, 128);

    // 8. Error envelope handling
    await assert.rejects(
      () => client.call('force.error'),
      (err) => {
        assert.ok(err instanceof AvalokiteError);
        assert.equal(err.status, 400);
        assert.equal(err.command, 'force.error');
        assert.match(err.message, /permission denied/);
        return true;
      }
    );

    console.log(`[ok] JS SDK stub suite passed (${recorded.length} Pumen calls verified).`);
  } finally {
    await new Promise((resolve) => server.close(resolve));
  }
}

async function runLiveTests(liveUrl) {
  const client = new AvalokiteClient({ baseUrl: liveUrl });
  const ping = await client.ping();
  assert.equal(ping.app, 'Avalokite');
  const presets = await client.presetList();
  assert.ok(Array.isArray(presets) && presets.length === 4);

  const created = await client.presetCreate('JS-SDK-Smoke', 'headless');
  assert.ok(created && created.id);
  try {
    const fetched = await client.avatarGet(created.id);
    assert.equal(fetched.id, created.id);
    const list = await client.avatarList();
    assert.ok(list.avatars.some((a) => a.id === created.id));
  } finally {
    await client.avatarDelete(created.id, { deleteDataDir: true });
  }
  console.log(`[ok] JS SDK live suite passed against ${liveUrl}.`);
}

await runStubTests();
if (process.env.AVK_LIVE_URL) {
  await runLiveTests(process.env.AVK_LIVE_URL);
}
