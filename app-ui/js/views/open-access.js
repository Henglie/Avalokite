/*
 * views/open-access.js - View 5: 普门开放 (Open Access: CLI / MCP / SDK)
 * Loopback daemon status (127.0.0.1:17890), copyable MCP JSON for Claude Desktop / Cursor / Antigravity
 * with 3-tier permission gate selector (readonly / manage / admin), CLI cheat sheet, JS & Python SDK examples.
 */
import { pumenCall, getBridgeMode } from '../bridge.js';
import { t } from '../i18n.js';
import { msym } from '../icons.js';
import { escHtml, copyText } from '../ui-helpers.js';

let mcpClient = 'claude_desktop';
let mcpTier = 'manage';
let mcpToolsPreset = 'full';
let mcpToolsCustom = 'avk_ping,avk_avatar_list,avk_page_markdown,avk_screenshot';
let sdkTab = 'js';

const MCP_TOOL_PRESETS = {
  full: '',
  agent_core: 'avk_ping,avk_avatar_list,avk_avatar_launch,avk_avatar_stop,agent,avk_page_markdown',
  fast_fetch: 'avk_ping,fast',
  firefox_bidi: 'avk_ping,avk_avatar_list,avk_avatar_launch,avk_avatar_stop,bidi,avk_tab_list,avk_tab_navigate,avk_screenshot',
  readonly_extract: 'avk_ping,avk_avatar_list,avk_tab_list,extract',
};

const MCP_SESSION_COLLAB_SNIPPET = `# 1. Start loopback HTTP MCP server (shared across multiple agents)
avk-mcp.exe --http 17891 --tier manage --pumen-url http://127.0.0.1:17890

# 2. Agent A & Agent B share one avatar via Mcp-Session-Id header
curl -X POST http://127.0.0.1:17891/mcp \\
  -H "Content-Type: application/json" \\
  -H "Mcp-Session-Id: team-alpha-01" \\
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"avk_page_state","arguments":{"avatar_id":"avk-agent-01"}}}'

# -> Response carries structuredContent.page_state:
# { "page_state": { "url": "https://example.org/", "title": "Example Domain", "http_status": 200 } }`;

function buildMcpJson(client, tier, toolsPreset = 'full', customCsv = '') {
  const safeTier = tier === 'readonly' || tier === 'admin' ? tier : 'manage';
  const serverKey = client === 'antigravity' ? 'avalokite-browser-hypervisor' : 'avalokite';
  const command = client === 'claude_desktop' ? 'C:\\Avalokite\\avk-mcp.exe' : 'avk-mcp.exe';
  const args = ['--stdio', '--tier', safeTier, '--pumen-url', 'http://127.0.0.1:17890'];
  const toolsCsv = toolsPreset === 'custom'
    ? String(customCsv || '').trim()
    : (MCP_TOOL_PRESETS[toolsPreset] || '');
  if (toolsCsv) {
    args.push('--tools', toolsCsv);
  }
  return JSON.stringify(
    {
      mcpServers: {
        [serverKey]: {
          command,
          args,
        },
      },
    },
    null,
    2
  );
}

const CLI_SNIPPETS = [
  { label: 'Ping Pumen daemon / check version', cmd: 'avk ping --json' },
  { label: 'Create from Agent Headed preset & launch', cmd: 'avk preset create "Agent-01" --preset agent_headed && avk launch <avatar-id>' },
  { label: 'List avatars & running PID/CDP ports', cmd: 'avk list --json' },
  { label: 'Take over Edge with Mobile UA', cmd: 'avk takeover "Edge-Mobile" --exe "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe" --recipe edge-installed --mobile' },
  { label: 'Freeze & restore semantic snapshot', cmd: 'avk snapshot freeze <avatar-id> --name "before-deploy" && avk snapshot restore <snap-id>' },
  { label: 'Dispatch external URL via protocol router', cmd: 'avk dispatch "https://example.org/s/demo123"' },
  { label: 'Non-stealing Agent screenshot & CDP input', cmd: 'avk screenshot <avatar-id> --out frame.png && avk agent-click <avatar-id> 420 260' },
  { label: 'Pure-Rust zero-render Fast Fetch (Markdown)', cmd: 'avk fast fetch "https://example.org/" --mode markdown --session research-1' },
  { label: 'Budgeted AXTree semantic snapshot & PageState', cmd: 'avk page semantic-tree <avatar-id> --max-bytes 16384 && avk page state <avatar-id>' },
];

const SDK_JS_EXAMPLE = `import { AvalokiteClient } from './sdk/js/index.mjs';

const avk = new AvalokiteClient('http://127.0.0.1:17890/pumen');
const info = await avk.ping();
console.log('Connected:', info.app, info.version);

// Create & launch non-stealing Agent Headed avatar
const avatar = await avk.createFromPreset('Agent-SDK', 'agent_headed');
const state = await avk.launch(avatar.id);
console.log('Running PID:', state.pid, 'CDP:', state.cdp_port);

// Navigate, capture screenshot, click without stealing user cursor
await avk.openTab(avatar.id, 'https://example.org/');
const shot = await avk.screenshot(avatar.id);
await avk.agentClick(avatar.id, 320, 240);
await avk.stop(avatar.id);`;

const SDK_PY_EXAMPLE = `from avalokite_sdk import AvalokiteClient

avk = AvalokiteClient("http://127.0.0.1:17890/pumen")
info = avk.ping()
print("Connected:", info["app"], info["version"])

# Create & launch non-stealing Agent Headed avatar
avatar = avk.create_from_preset("Agent-Py", "agent_headed")
state = avk.launch(avatar["id"])
print("PID:", state["pid"], "CDP:", state["cdp_port"])

# Semantic snapshot freeze & clean stop
snap = avk.freeze_snapshot(avatar["id"], name="py-checkpoint")
avk.stop(avatar["id"])`;

export async function renderOpenAccess(container) {
  const [ping, gwData, envData] = await Promise.all([
    pumenCall('ping').catch(() => ({ app: 'Avalokite', version: '0.0.2' })),
    pumenCall('gateway.endpoints', {}).catch(() => null),
    pumenCall('system.env_keys', {}).catch(() => null),
  ]);
  const mode = getBridgeMode();
  const daemonOnline = mode === 'tauri' || mode === 'http';

  const gwBase = gwData?.base_url || 'http://127.0.0.1:17890';
  const gwCswsh = gwData?.cswsh_origin_guard !== false;
  const gwHeartbeat = gwData?.heartbeat_secs ?? 30;
  const gwEndpoints = Array.isArray(gwData) ? gwData : (gwData?.endpoints || []);
  const envKeys = Array.isArray(envData) ? envData : (envData?.keys || []);

  const renderGatewayRows = (endpoints) => {
    if (!endpoints.length) {
      return `<p class="avk-muted">${escHtml(t('open.gatewayEmpty'))}</p>`;
    }
    return endpoints.map((ep) => {
      const aid = ep.avatar_id || ep.id || 'unknown';
      const wsUrl = ep.ws_url || `ws://127.0.0.1:17890/cdp/${aid}`;
      const httpPath = ep.http_path || `/cdp/${aid}`;
      const enabled = ep.enabled !== false;
      const clients = ep.active_ws_clients ?? ep.clients ?? 0;
      return `
        <div class="avk-gateway-row" data-gw-avatar="${escHtml(aid)}">
          <div class="avk-gateway-info">
            <div class="avk-chip-row">
              <strong>${escHtml(ep.avatar_name || aid)}</strong>
              <span class="avk-mono-badge">${escHtml(httpPath)}</span>
              <span class="avk-chip ${enabled ? 'avk-chip-success' : 'avk-chip-subtle'}">${escHtml(enabled ? t('open.gatewayClients', { count: clients }) : t('open.gatewayDisabled'))}</span>
            </div>
            <div class="avk-path-line avk-mono" title="${escHtml(wsUrl)}">${escHtml(wsUrl)}</div>
          </div>
          <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" data-copy-gw-url="${escHtml(wsUrl)}">${msym('content_copy')}<span>${escHtml(t('common.copy'))}</span></button>
        </div>
      `;
    }).join('');
  };

  container.innerHTML = `
    <div class="avk-view avk-view-open">
      <header class="avk-page-head">
        <div>
          <h1 class="avk-page-title">${msym('electrical_services')}<span>${escHtml(t('open.title'))}</span></h1>
          <p class="avk-page-sub">${escHtml(t('open.subtitle'))}</p>
        </div>
      </header>

      <section class="avk-panel avk-status-card" data-tone="${daemonOnline ? 'success' : 'warn'}">
        <div class="avk-panel-head">
          <h2 class="avk-panel-title">${msym('dns')}<span>${escHtml(t('open.daemonTitle'))}</span></h2>
          <span class="avk-chip ${daemonOnline ? 'avk-chip-success' : 'avk-chip-warn'}">● ${daemonOnline ? '127.0.0.1:17890 READY' : escHtml(t('topbar.modePreview'))}</span>
        </div>
        <dl class="avk-kv-list">
          <dt>${escHtml(t('open.daemonAddr'))}</dt><dd class="avk-mono">http://127.0.0.1:17890/pumen</dd>
          <dt>Health Endpoint</dt><dd class="avk-mono">GET http://127.0.0.1:17890/health</dd>
          <dt>Version</dt><dd class="avk-mono">${escHtml(ping.version || '0.0.2')}</dd>
        </dl>
        <p class="avk-muted">${escHtml(t('open.daemonSecurity'))}</p>
      </section>

      <!-- Wave 4: Single-Port Loopback CDP Gateway -->
      <section class="avk-panel" id="oaGatewayPanel">
        <div class="avk-panel-head">
          <h2 class="avk-panel-title">${msym('link')}<span>${escHtml(t('open.gatewayTitle'))}</span></h2>
          <div class="avk-head-actions">
            ${gwCswsh ? `<span class="avk-chip avk-chip-success">✓ ${escHtml(t('open.gatewayCswshBadge'))}</span>` : ''}
            <span class="avk-chip avk-chip-subtle">${escHtml(t('open.gatewayHeartbeatBadge'))} (${gwHeartbeat}s)</span>
            <button type="button" class="avk-btn avk-btn-text avk-btn-sm" id="oaGatewayRefresh">${msym('refresh')}<span>${escHtml(t('common.refresh'))}</span></button>
          </div>
        </div>
        <div class="avk-chip-row">
          <span class="avk-muted">${escHtml(t('open.gatewayBaseUrl'))}:</span>
          <span class="avk-mono-badge">${escHtml(gwBase)}/cdp/{id}</span>
        </div>
        <div id="oaGatewayList" class="avk-stack-sm">${renderGatewayRows(gwEndpoints)}</div>
      </section>

      <!-- MCP Config Generator with --tools Subset Preset -->
      <section class="avk-panel">
        <div class="avk-panel-head">
          <h2 class="avk-panel-title">${msym('smart_toy')}<span>${escHtml(t('open.mcpTitle'))}</span></h2>
          <button type="button" class="avk-btn avk-btn-filled" id="oaCopyMcp">${msym('content_copy')}<span>${escHtml(t('common.copy'))} JSON</span></button>
        </div>
        <div class="avk-form-grid-3">
          <label class="avk-field">
            <span>${escHtml(t('open.mcpClient'))}</span>
            <select id="oaMcpClient">
              <option value="claude_desktop" ${mcpClient === 'claude_desktop' ? 'selected' : ''}>Claude Desktop</option>
              <option value="cursor" ${mcpClient === 'cursor' ? 'selected' : ''}>Cursor</option>
              <option value="windsurf" ${mcpClient === 'windsurf' ? 'selected' : ''}>Windsurf</option>
              <option value="antigravity" ${mcpClient === 'antigravity' ? 'selected' : ''}>Antigravity</option>
            </select>
          </label>
          <label class="avk-field">
            <span>${escHtml(t('open.mcpTier'))}</span>
            <select id="oaMcpTier">
              <option value="readonly" ${mcpTier === 'readonly' ? 'selected' : ''}>${escHtml(t('open.tier.readonly'))}</option>
              <option value="manage" ${mcpTier === 'manage' ? 'selected' : ''}>${escHtml(t('open.tier.manage'))}</option>
              <option value="admin" ${mcpTier === 'admin' ? 'selected' : ''}>${escHtml(t('open.tier.admin'))}</option>
            </select>
          </label>
          <label class="avk-field">
            <span>${escHtml(t('open.mcpToolsPreset'))}</span>
            <select id="oaMcpToolsPreset">
              <option value="full" ${mcpToolsPreset === 'full' ? 'selected' : ''}>${escHtml(t('open.mcpToolsFull'))}</option>
              <option value="agent_core" ${mcpToolsPreset === 'agent_core' ? 'selected' : ''}>${escHtml(t('open.mcpToolsAgentCore'))}</option>
              <option value="fast_fetch" ${mcpToolsPreset === 'fast_fetch' ? 'selected' : ''}>${escHtml(t('open.mcpToolsFastFetch'))}</option>
              <option value="firefox_bidi" ${mcpToolsPreset === 'firefox_bidi' ? 'selected' : ''}>${escHtml(t('open.mcpToolsFirefoxBidi'))}</option>
              <option value="readonly_extract" ${mcpToolsPreset === 'readonly_extract' ? 'selected' : ''}>${escHtml(t('open.mcpToolsReadonlyExtract'))}</option>
              <option value="custom" ${mcpToolsPreset === 'custom' ? 'selected' : ''}>${escHtml(t('open.mcpToolsCustom'))}</option>
            </select>
          </label>
        </div>
        <input type="text" class="avk-mono" id="oaMcpToolsCustom" value="${escHtml(mcpToolsCustom)}" placeholder="${escHtml(t('open.mcpToolsCustomPlaceholder'))}" ${mcpToolsPreset === 'custom' ? '' : 'hidden'} />
        <p class="avk-muted">${escHtml(t('open.mcpToolsHint'))}</p>
        <pre class="avk-code-box" id="oaMcpCode">${escHtml(buildMcpJson(mcpClient, mcpTier, mcpToolsPreset, mcpToolsCustom))}</pre>

        <div class="avk-subcard" id="oaSessionCollabCard">
          <div class="avk-panel-head">
            <div class="avk-chip-row">
              <span class="avk-field-label">${escHtml(t('open.sessionCollabTitle'))}</span>
              <span class="avk-chip avk-chip-primary">${escHtml(t('open.sessionCollabBadge'))}</span>
            </div>
            <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="oaCopySessionSnippet">${msym('content_copy')}<span>${escHtml(t('common.copy'))}</span></button>
          </div>
          <p class="avk-muted">${escHtml(t('open.sessionCollabDesc'))}</p>
          <pre class="avk-code-box avk-code-compact" id="oaSessionCollabCode">${escHtml(MCP_SESSION_COLLAB_SNIPPET)}</pre>
        </div>
      </section>

      <!-- Wave 4: $AVK_* Secret Placeholder Key Names (Names Only, Never Values) -->
      <section class="avk-panel" id="oaEnvKeysPanel">
        <div class="avk-panel-head">
          <h2 class="avk-panel-title">${msym('vpn_key')}<span>${escHtml(t('open.envKeysTitle'))}</span></h2>
          <span class="avk-chip avk-chip-subtle">${envKeys.length} keys · values hidden</span>
        </div>
        <p class="avk-muted">${escHtml(t('open.envKeysDesc'))}</p>
        <div class="avk-chip-row" id="oaEnvKeysList">
          ${envKeys.length
            ? envKeys.map((k) => `<span class="avk-mono-badge">$${escHtml(String(k).replace(/^\$/, ''))}</span>`).join('')
            : `<p class="avk-muted">${escHtml(t('open.envKeysEmpty'))}</p>`}
        </div>
      </section>

      <!-- CLI Cheat Sheet -->
      <section class="avk-panel">
        <h2 class="avk-panel-title">${msym('terminal')}<span>${escHtml(t('open.cliTitle'))}</span></h2>
        <div class="avk-stack-sm">
          ${CLI_SNIPPETS.map((item, idx) => `
            <div class="avk-cmd-item">
              <div class="avk-cmd-meta">${escHtml(item.label)}</div>
              <div class="avk-cmd-row">
                <code class="avk-cmd-code">${escHtml(item.cmd)}</code>
                <button type="button" class="avk-btn avk-btn-text" data-copy-cli="${idx}">${msym('content_copy')}<span>${escHtml(t('common.copy'))}</span></button>
              </div>
            </div>
          `).join('')}
        </div>
      </section>

      <!-- SDK Examples -->
      <section class="avk-panel">
        <div class="avk-panel-head">
          <h2 class="avk-panel-title">${msym('code_blocks')}<span>${escHtml(t('open.sdkTitle'))}</span></h2>
          <div class="avk-head-actions">
            <div class="avk-seg">
              <button type="button" class="avk-seg-btn ${sdkTab === 'js' ? 'active' : ''}" data-sdk-tab="js">JavaScript (ESM)</button>
              <button type="button" class="avk-seg-btn ${sdkTab === 'py' ? 'active' : ''}" data-sdk-tab="py">Python 3</button>
            </div>
            <button type="button" class="avk-btn avk-btn-tonal" id="oaCopySdk">${msym('content_copy')}<span>${escHtml(t('common.copy'))}</span></button>
          </div>
        </div>
        <pre class="avk-code-box" id="oaSdkCode">${escHtml(sdkTab === 'js' ? SDK_JS_EXAMPLE : SDK_PY_EXAMPLE)}</pre>
      </section>
    </div>
  `;

  const bindGatewayCopy = () => {
    container.querySelectorAll('[data-copy-gw-url]').forEach((btn) => {
      btn.addEventListener('click', () => {
        copyText(btn.dataset.copyGwUrl, t('common.copied'));
      });
    });
  };
  bindGatewayCopy();

  container.querySelector('#oaGatewayRefresh')?.addEventListener('click', async () => {
    const fresh = await pumenCall('gateway.endpoints', {}).catch(() => null);
    const list = Array.isArray(fresh) ? fresh : (fresh?.endpoints || []);
    const host = container.querySelector('#oaGatewayList');
    if (host) {
      host.innerHTML = renderGatewayRows(list);
      bindGatewayCopy();
    }
  });

  const updateMcp = () => {
    mcpClient = container.querySelector('#oaMcpClient').value;
    mcpTier = container.querySelector('#oaMcpTier').value;
    mcpToolsPreset = container.querySelector('#oaMcpToolsPreset').value;
    const customInput = container.querySelector('#oaMcpToolsCustom');
    if (customInput) {
      customInput.hidden = mcpToolsPreset !== 'custom';
      mcpToolsCustom = customInput.value;
    }
    container.querySelector('#oaMcpCode').textContent = buildMcpJson(mcpClient, mcpTier, mcpToolsPreset, mcpToolsCustom);
  };
  container.querySelector('#oaMcpClient')?.addEventListener('change', updateMcp);
  container.querySelector('#oaMcpTier')?.addEventListener('change', updateMcp);
  container.querySelector('#oaMcpToolsPreset')?.addEventListener('change', updateMcp);
  container.querySelector('#oaMcpToolsCustom')?.addEventListener('input', updateMcp);
  container.querySelector('#oaCopyMcp')?.addEventListener('click', () => {
    copyText(container.querySelector('#oaMcpCode').textContent, t('common.copied'));
  });
  container.querySelector('#oaCopySessionSnippet')?.addEventListener('click', () => {
    copyText(container.querySelector('#oaSessionCollabCode').textContent, t('common.copied'));
  });

  container.querySelectorAll('[data-copy-cli]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const item = CLI_SNIPPETS[Number(btn.dataset.copyCli)];
      if (item) copyText(item.cmd, t('common.copied'));
    });
  });

  container.querySelectorAll('[data-sdk-tab]').forEach((btn) => {
    btn.addEventListener('click', () => {
      sdkTab = btn.dataset.sdkTab;
      container.querySelectorAll('[data-sdk-tab]').forEach((b) => b.classList.toggle('active', b.dataset.sdkTab === sdkTab));
      container.querySelector('#oaSdkCode').textContent = sdkTab === 'js' ? SDK_JS_EXAMPLE : SDK_PY_EXAMPLE;
    });
  });
  container.querySelector('#oaCopySdk')?.addEventListener('click', () => {
    copyText(container.querySelector('#oaSdkCode').textContent, t('common.copied'));
  });
}
