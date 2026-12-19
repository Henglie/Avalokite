/*
 * views/kernels.js - View 3: 法相与接管 (Kernels & Universal Takeover Workbench)
 * - Universal Browser Takeover & Multi-Instance Center (ALL host/portable/domestic/Electron browsers)
 * - Universal Binary / Portable Folder Static Prober (takeover.probe_binary) & Isolated Live Probe (takeover.live_probe)
 * - Universal Adapter Recipe Manager (Built-in + Custom recipe.upsert / recipe.delete)
 * - Playwright 3-kernel 1-click installer + live polling log + install command
 * - Auto-discovered System Browser Profiles with 1-click pre-filled Takeover Wizard & Deconstruct/Transplant
 * - Reusable Component Library (积木库), Honest Capability Matrix, and Protocol & Link Dispatcher
 */
import { pumenCall } from '../bridge.js';
import { t } from '../i18n.js';
import { msym } from '../icons.js';
import { escHtml, formatBytes, showToast, copyText, openOverlay } from '../ui-helpers.js';
import { mountDeconstructTransplantCard } from './fajuan.js';

let pwTarget = 'all';
let libFilter = 'all';
let recipeCatFilter = 'all';
let activeInstallTaskId = '';
let installPollTimer = null;
let lastProbeInput = '';
let lastProbeResult = null;
let lastLiveProbeResult = null;

const MOBILE_UA_PRESETS = [
  {
    id: 'desktop',
    labelKey: 'kernels.uaPreset.desktop',
    mobile: false,
    ua: null,
    platform: null,
    w: null,
    h: null,
    dpr: null,
  },
  {
    id: 'android_chrome',
    labelKey: 'kernels.uaPreset.android_chrome',
    mobile: true,
    ua: 'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36',
    platform: 'Linux armv8l',
    w: 390,
    h: 844,
    dpr: 3.0,
  },
  {
    id: 'ios_safari',
    labelKey: 'kernels.uaPreset.ios_safari',
    mobile: true,
    ua: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.6 Mobile/15E148 Safari/604.1',
    platform: 'iPhone',
    w: 393,
    h: 852,
    dpr: 3.0,
  },
  {
    id: 'android_edge',
    labelKey: 'kernels.uaPreset.android_edge',
    mobile: true,
    ua: 'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36 EdgA/131.0.0.0',
    platform: 'Linux armv8l',
    w: 390,
    h: 844,
    dpr: 3.0,
  },
];

const QUICK_ROUTE_SUGGESTIONS = ['*example.org*', '*pan.baidu.com*', '*github.com*'];
const QUICK_HKCU_SCHEMES = ['avk', 'qqbrowser', 'se360', '360chrome', 'http', 'https'];

function capCell(supported) {
  return supported
    ? `<span class="avk-cap-yes" title="${escHtml(t('common.supported'))}">✓</span>`
    : `<span class="avk-cap-no" title="${escHtml(t('common.unsupported'))}">×</span>`;
}

function stopInstallPolling() {
  if (installPollTimer) {
    clearTimeout(installPollTimer);
    installPollTimer = null;
  }
}

function getRecipeCategory(recipe) {
  if (!recipe) return 'universal';
  if (recipe.is_custom) return 'custom';
  const c = String(recipe.category || '').toLowerCase();
  if (c === 'universal' || c === 'mainstream' || c === 'domestic' || c === 'custom') return c;
  const id = String(recipe.id || '').toLowerCase();
  if (/360|qq|sogou|uc|2345|liebao|baidu|maxthon/.test(id)) {
    return 'domestic';
  }
  if (/universal|electron|webkit|generic/.test(id)) {
    return 'universal';
  }
  return 'mainstream';
}

function categoryLabel(cat) {
  switch (cat) {
    case 'universal':
      return t('kernels.recipesCatUniversal');
    case 'mainstream':
      return t('kernels.recipesCatMainstream');
    case 'domestic':
      return t('kernels.recipesCatDomestic');
    case 'custom':
      return t('kernels.recipesCatCustom');
    default:
      return cat;
  }
}

function categoryChipClass(cat) {
  switch (cat) {
    case 'custom':
      return 'avk-chip-primary';
    case 'domestic':
      return 'avk-chip-warn';
    case 'mainstream':
      return 'avk-chip-success';
    default:
      return 'avk-chip-subtle';
  }
}

function getKernelCategory(kernel, recipesById) {
  if (!kernel) return 'universal';
  if (kernel.recipe_id && recipesById.has(kernel.recipe_id)) {
    return getRecipeCategory(recipesById.get(kernel.recipe_id));
  }
  const probe = `${kernel.id || ''} ${kernel.name || ''} ${kernel.executable_path || ''}`.toLowerCase();
  if (/360|qqbrowser|sogou|ucbrowser|2345|liebao/.test(probe)) {
    return 'domestic';
  }
  if (kernel.source === 'playwright' || kernel.kind === 'electron' || kernel.kind === 'webkit') {
    return 'universal';
  }
  return 'mainstream';
}

function renderInstallStatusMarkup(task) {
  if (!task) return '';
  const status = String(task.status || 'running').toLowerCase();
  const isDone = status === 'succeeded' || status === 'completed' || status === 'done';
  const isErr = status === 'failed' || status === 'error';
  const tone = isDone ? 'success' : isErr ? 'error' : 'primary';
  const chipCls = isDone ? 'avk-chip-success' : isErr ? 'avk-chip-error' : 'avk-chip-primary';
  const label = isDone
    ? t('kernels.pwStatusSucceeded')
    : isErr
      ? t('kernels.pwStatusFailed')
      : t('kernels.pwStatusRunning');
  const logs = Array.isArray(task.log_tail)
    ? task.log_tail.join('\n')
    : Array.isArray(task.logs)
      ? task.logs.join('\n')
      : String(task.log_tail || task.output || task.error || '');

  return `
    <div class="avk-subcard avk-status-card" data-tone="${tone}">
      <div class="avk-subcard-row">
        <strong>${escHtml(t('kernels.pwStatusTitle'))}: ${escHtml(task.target || pwTarget)}</strong>
        <span class="avk-chip ${chipCls}">● ${escHtml(label)}</span>
      </div>
      ${task.command ? `<code class="avk-url-line">${escHtml(task.command)}</code>` : ''}
      ${task.error ? `<p class="avk-warn-text">${escHtml(task.error)}</p>` : ''}
      ${logs ? `<pre class="avk-code-box avk-install-log">${escHtml(logs)}</pre>` : ''}
    </div>
  `;
}

function inferRecipeForProfile(profile, kernels) {
  const probe = `${profile.id || ''} ${profile.browser_name || ''} ${profile.profile_dir || ''}`.toLowerCase();
  const kind = String(profile.kernel_kind || '').toLowerCase();
  const pick = (recipeId, matchFn, mobile = false) => ({
    recipeId,
    kernel: kernels.find(matchFn) || null,
    mobile,
  });

  if (probe.includes('360se')) return pick('360-se', (x) => x.recipe_id === '360-se' || String(x.executable_path || '').toLowerCase().includes('360se'));
  if (probe.includes('360chrome')) return pick('360-chrome', (x) => x.recipe_id === '360-chrome' || String(x.executable_path || '').toLowerCase().includes('360chrome'));
  if (probe.includes('qqbrowser')) return pick('qq-browser', (x) => x.recipe_id === 'qq-browser' || String(x.executable_path || '').toLowerCase().includes('qqbrowser'));
  if (probe.includes('sogou')) return pick('sogou-explorer', (x) => x.recipe_id === 'sogou-explorer' || String(x.executable_path || '').toLowerCase().includes('sogou'));
  if (probe.includes('ucbrowser')) return pick('uc-browser', (x) => x.recipe_id === 'uc-browser' || String(x.executable_path || '').toLowerCase().includes('ucbrowser'));
  if (probe.includes('2345')) return pick('2345-explorer', (x) => x.recipe_id === '2345-explorer' || String(x.executable_path || '').toLowerCase().includes('2345'));
  if (probe.includes('liebao')) return pick('liebao-browser', (x) => x.recipe_id === 'liebao-browser' || String(x.executable_path || '').toLowerCase().includes('liebao'));
  if (probe.includes('brave')) return pick('brave-browser', (x) => x.recipe_id === 'brave-browser' || String(x.executable_path || '').toLowerCase().includes('brave'));
  if (probe.includes('vivaldi')) return pick('vivaldi-browser', (x) => x.recipe_id === 'vivaldi-browser' || String(x.executable_path || '').toLowerCase().includes('vivaldi'));
  if (probe.includes('opera')) return pick('opera-browser', (x) => x.recipe_id === 'opera-browser' || String(x.executable_path || '').toLowerCase().includes('opera'));
  if (kind === 'gecko' || probe.includes('firefox')) return pick('firefox-gecko', (x) => x.kind === 'gecko');
  if (probe.includes('edge')) return pick('edge-installed', (x) => x.id === 'sys:edge' || String(x.executable_path || '').toLowerCase().includes('msedge'));
  return pick('chrome-installed', (x) => x.id === 'sys:chrome' || String(x.executable_path || '').toLowerCase().includes('chrome.exe'));
}

function renderStaticProbeMarkup(res) {
  if (!res) return '';
  const family = String(res.engine_family || 'unknown');
  const familyTone = family === 'chromium' ? 'success' : family === 'dualcore_chromium' || family === 'electron_cef' ? 'primary' : 'warn';
  const markers = Array.isArray(res.detected_markers) ? res.detected_markers : [];
  const rec = res.synthesized_recipe || null;
  const matched = Boolean(res.matched_recipe_id);

  return `
    <div class="avk-subcard avk-status-card avk-probe-result" data-tone="${familyTone}">
      <div class="avk-subcard-row">
        <div class="avk-pill-strip">
          <span class="avk-chip avk-chip-primary">${escHtml(t('kernels.probeEngineLabel'))}: ${escHtml(family)}</span>
          <span class="avk-chip ${matched ? 'avk-chip-success' : 'avk-chip-warn'}">
            ${escHtml(matched ? t('kernels.probeMatchedRecipe') : t('kernels.probeSynthesizedRecipe'))}: ${escHtml(res.matched_recipe_id || rec?.id || 'custom')}
          </span>
        </div>
      </div>
      <div class="avk-pill-strip">
        <span class="avk-chip ${res.supports_cdp_likely ? 'avk-chip-success' : 'avk-chip-neutral'}">
          ${res.supports_cdp_likely ? '✓' : '×'} ${escHtml(t('kernels.probeCdpLikely'))}
        </span>
        <span class="avk-chip ${res.supports_extensions_likely ? 'avk-chip-success' : 'avk-chip-neutral'}">
          ${res.supports_extensions_likely ? '✓' : '×'} ${escHtml(t('kernels.probeExtLikely'))}
        </span>
        <span class="avk-chip ${res.recommend_env_isolation ? 'avk-chip-warn' : 'avk-chip-subtle'}">
          ${res.recommend_env_isolation ? '●' : '×'} ${escHtml(t('kernels.probeEnvIsolation'))}
        </span>
      </div>
      <p class="avk-mono avk-path-line" title="${escHtml(res.executable_path || '')}">${escHtml(res.executable_path || res.input_path || '')}</p>
      ${markers.length ? `
        <div class="avk-pill-strip">
          <span class="avk-suggest-label">${escHtml(t('kernels.probeMarkersLabel'))}:</span>
          ${markers.map((m) => `<span class="avk-mono-badge">${escHtml(m)}</span>`).join('')}
        </div>
      ` : ''}
      ${res.notes ? `<p class="avk-slice-note">${escHtml(res.notes)}</p>` : ''}
      <div class="avk-card-actions">
        <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="utUseProbeTakeoverBtn">
          ${msym('swap_horiz')}<span>${escHtml(t('kernels.probeUseTakeoverBtn'))}</span>
        </button>
        ${rec ? `
          <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="utSaveSynthesizedBtn">
            ${msym('add')}<span>${escHtml(t('kernels.probeSaveRecipeBtn'))}</span>
          </button>
        ` : ''}
        <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="utProbeResultLiveBtn">
          ${msym('speed')}<span>${escHtml(t('kernels.probeLiveBtn'))}</span>
        </button>
      </div>
    </div>
  `;
}

function renderLiveProbeMarkup(res) {
  if (!res) return '';
  const tone = res.launched && res.cdp_available ? 'success' : res.launched ? 'warn' : 'error';
  return `
    <div class="avk-subcard avk-status-card avk-probe-result" data-tone="${tone}">
      <div class="avk-subcard-row">
        <strong>${msym('speed')} ${escHtml(t('kernels.probeLiveTitle'))}</strong>
        <span class="avk-mono-badge">${escHtml(t('kernels.probeLiveDuration', { ms: res.duration_ms ?? 0 }))}</span>
      </div>
      <div class="avk-pill-strip">
        <span class="avk-chip ${res.launched ? 'avk-chip-success' : 'avk-chip-error'}">
          ${res.launched ? '✓' : '×'} ${escHtml(t('kernels.probeLiveLaunched'))}
        </span>
        <span class="avk-chip ${res.cdp_available ? 'avk-chip-success' : 'avk-chip-warn'}">
          ${res.cdp_available ? '✓' : '×'} ${escHtml(t('kernels.probeLiveCdp'))}${res.cdp_browser ? `: ${escHtml(res.cdp_browser)}` : ''}
        </span>
        <span class="avk-chip ${res.ua_override_ok ? 'avk-chip-success' : 'avk-chip-neutral'}">
          ${res.ua_override_ok ? '✓' : '×'} ${escHtml(t('kernels.probeLiveUa'))}
        </span>
      </div>
      ${res.note ? `<p class="avk-slice-note">${escHtml(res.note)}</p>` : ''}
    </div>
  `;
}

export async function renderKernels(container, ctx) {
  stopInstallPolling();
  container.innerHTML = `<div class="avk-loading">${escHtml(t('common.loading'))}</div>`;

  const [kernels, matrix, recipes, routes, avData, hint, profilesRaw, templatesRaw] = await Promise.all([
    pumenCall('kernel.list').catch(() => []),
    pumenCall('kernel.matrix').catch(() => []),
    pumenCall('recipe.list').catch(() => []),
    pumenCall('route.list').catch(() => []),
    pumenCall('avatar.list').catch(() => ({ avatars: [] })),
    pumenCall('kernel.install_hint', { target: pwTarget }).catch(() => ({ command: '' })),
    pumenCall('takeover.discover_profiles').catch(() => []),
    pumenCall('library.list').catch(() => []),
  ]);

  const avatars = avData.avatars || [];
  const runningIds = new Set((avData.states || []).filter((st) => st.running).map((st) => st.avatar_id));
  const avatarNameById = new Map(avatars.map((a) => [a.id, a.name]));
  const recipesById = new Map(recipes.map((r) => [r.id, r]));
  const discoveredProfiles = Array.isArray(profilesRaw) ? profilesRaw : (profilesRaw?.profiles || []);
  const allTemplates = Array.isArray(templatesRaw) ? templatesRaw : (templatesRaw?.templates || []);

  // Sort discovered browsers: system browsers first (universal host coverage), then playwright/other kernels
  const orderedBrowsers = [
    ...kernels.filter((k) => k.source === 'system'),
    ...kernels.filter((k) => k.source !== 'system'),
  ];
  const defaultBrowser = orderedBrowsers[0] || null;

  const kernelCards = kernels.length
    ? kernels.map((k) => {
        const cat = getKernelCategory(k, recipesById);
        return `
          <article class="avk-card avk-kernel-card avk-status-card" data-tone="${k.verified ? 'success' : 'warn'}">
            <div class="avk-card-head">
              <div class="avk-icon-badge">${msym(k.source === 'playwright' ? 'memory' : 'computer')}</div>
              <div class="avk-card-titles">
                <h3 class="avk-card-title">${escHtml(k.name)}</h3>
                <div class="avk-avatar-meta">
                  <span class="avk-chip ${categoryChipClass(cat)}">${escHtml(categoryLabel(cat))}</span>
                  <span class="avk-chip avk-chip-subtle">${escHtml(k.kind)}</span>
                  <span class="avk-chip ${k.verified ? 'avk-chip-success' : 'avk-chip-warn'}">${escHtml(k.verified ? t('common.verified') : t('common.experimental'))}</span>
                </div>
              </div>
            </div>
            <p class="avk-mono avk-path-line" title="${escHtml(k.executable_path)}">${escHtml(k.executable_path)}</p>
            <div class="avk-card-actions">
              <button type="button" class="avk-btn avk-btn-filled" data-takeover-kernel="${escHtml(k.id)}">
                ${msym('swap_horiz')}<span>${escHtml(t('kernels.takeoverBtn'))}</span>
              </button>
            </div>
          </article>
        `;
      }).join('')
    : `<p class="avk-muted">${escHtml(t('common.noData'))}</p>`;

  const profileCards = discoveredProfiles.length
    ? discoveredProfiles.map((pr, idx) => {
        const ins = pr.inspection || {};
        const extCount = Array.isArray(ins.extension_ids) ? ins.extension_ids.length : 0;
        const bmCount = ins.bookmark_count ?? 0;
        const totalSize = formatBytes(ins.total_bytes || 0);
        return `
          <article class="avk-card avk-kernel-card avk-status-card" data-tone="${ins.has_abe_key ? 'warn' : 'primary'}">
            <div class="avk-card-head">
              <div class="avk-icon-badge">${msym('devices')}</div>
              <div class="avk-card-titles">
                <h3 class="avk-card-title">${escHtml(pr.browser_name || pr.id)}</h3>
                <div class="avk-avatar-meta">
                  <span class="avk-chip avk-chip-subtle">${escHtml(pr.kernel_kind || ins.detected_kind || 'chromium')}</span>
                  ${ins.has_abe_key ? `<span class="avk-chip avk-chip-warn">${escHtml(t('kernels.profileAbeBadge'))}</span>` : ''}
                </div>
              </div>
            </div>
            <div class="avk-badge-strip">
              <span class="avk-mono-badge">${escHtml(t('kernels.profileBookmarks', { count: bmCount }))}</span>
              <span class="avk-mono-badge">${escHtml(t('kernels.profileExts', { count: extCount }))}</span>
              <span class="avk-mono-badge">${escHtml(totalSize)}</span>
            </div>
            <p class="avk-mono avk-path-line" title="${escHtml(pr.profile_dir)}">${escHtml(pr.profile_dir)}</p>
            <div class="avk-card-actions">
              <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" data-takeover-profile="${idx}">
                ${msym('swap_horiz')}<span>${escHtml(t('kernels.profileTakeoverBtn'))}</span>
              </button>
              <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" data-deconstruct-profile="${idx}">
                ${msym('layers')}<span>${escHtml(t('deconstruct.quickAnalyze'))}</span>
              </button>
            </div>
          </article>
        `;
      }).join('')
    : `<p class="avk-muted">${escHtml(t('common.noData'))}</p>`;

  const matrixRows = matrix.map((m) => `
    <tr data-matrix-row="${escHtml(m.kind)}">
      <td><strong>${escHtml(m.kind)}</strong></td>
      <td class="avk-cell-center">${capCell(m.isolated_profile)}</td>
      <td class="avk-cell-center">${capCell(m.headless)}</td>
      <td class="avk-cell-center">${capCell(m.cdp_full_control)}</td>
      <td class="avk-cell-center" data-cap-bidi="${escHtml(m.kind)}">${capCell(Boolean(m.webdriver_bidi))}</td>
      <td class="avk-cell-center">${capCell(m.proxy_per_avatar)}</td>
      <td class="avk-cell-center">${capCell(m.ua_and_client_hints)}</td>
      <td class="avk-cell-center">${capCell(m.extensions_unpacked)}</td>
      <td class="avk-cell-center">${capCell(m.js_identity_shield)}</td>
      <td class="avk-cell-center">${capCell(m.semantic_snapshot)}</td>
      <td class="avk-notes-cell">${escHtml(m.notes)}</td>
    </tr>
  `).join('');

  const routeRows = routes.length
    ? routes.map((r) => `
        <tr>
          <td><span class="avk-chip ${r.enabled ? 'avk-chip-success' : 'avk-chip-neutral'}">${r.enabled ? '●' : '×'} #${r.priority}</span></td>
          <td><strong>${escHtml(r.name)}</strong></td>
          <td class="avk-mono">${escHtml(r.scheme)}://${escHtml(r.host_pattern)}${escHtml(r.path_pattern)}</td>
          <td>${r.action === 'ask' ? 'ask (临选弹窗)' : escHtml(avatarNameById.get(r.target_avatar_id) || r.target_avatar_id || '—')}</td>
          <td>
            <button type="button" class="avk-btn avk-btn-text avk-btn-danger-text" data-del-route="${escHtml(r.id)}">${msym('delete')}</button>
          </td>
        </tr>
      `).join('')
    : `<tr><td colspan="5" class="avk-muted">${escHtml(t('common.noData'))}</td></tr>`;

  const browserOptionsHtml = [
    ...orderedBrowsers.map((k) => {
      const cat = getKernelCategory(k, recipesById);
      const selected = defaultBrowser && k.id === defaultBrowser.id ? 'selected' : '';
      return `<option value="${escHtml(k.id)}" ${selected}>[${escHtml(categoryLabel(cat))}] ${escHtml(k.name)} (${escHtml(k.kind)})</option>`;
    }),
    `<option value="__custom__" ${orderedBrowsers.length === 0 ? 'selected' : ''}>${escHtml(t('kernels.quickCustomOption'))}</option>`,
  ].join('');

  container.innerHTML = `
    <div class="avk-view avk-view-kernels">
      <header class="avk-page-head">
        <div>
          <h1 class="avk-page-title">${msym('memory')}<span>${escHtml(t('kernels.title'))}</span></h1>
          <p class="avk-page-sub">${escHtml(t('kernels.subtitle'))}</p>
        </div>
        <div class="avk-head-actions">
          <button type="button" class="avk-btn avk-btn-filled" id="krOpenWizard">${msym('swap_horiz')}<span>${escHtml(t('kernels.takeoverBtn'))}</span></button>
          <button type="button" class="avk-btn avk-btn-tonal" id="krRescan">${msym('refresh')}<span>${escHtml(t('kernels.scanBtn'))}</span></button>
        </div>
      </header>

      <!-- Universal Browser Takeover, Binary Prober & Multi-Instance Center -->
      <section class="avk-panel avk-status-card avk-quick-highlight" data-tone="primary" id="universalTakeoverCenter">
        <div class="avk-panel-head">
          <div>
            <h2 class="avk-panel-title">${msym('rocket_launch')}<span>${escHtml(t('kernels.quickTitle'))}</span></h2>
            <p class="avk-section-desc">${escHtml(t('kernels.quickDesc'))}</p>
          </div>
          <span class="avk-chip avk-chip-success">● ${escHtml(t('kernels.quickDetected', { count: orderedBrowsers.length }))}</span>
        </div>

        <div class="avk-ut-section">
          <!-- 1. Universal Quick Multi-Instance Cloner -->
          <div class="avk-subcard" id="universalQuickCloner">
            <h3 class="avk-subhead">${msym('bolt')}<span>${escHtml(t('kernels.quickClonerSubhead'))}</span></h3>
            <div class="avk-form-grid-3">
              <label class="avk-field">
                <span>${escHtml(t('kernels.quickBrowser'))}</span>
                <select id="utBrowserSelect">${browserOptionsHtml}</select>
              </label>
              <label class="avk-field">
                <span>${escHtml(t('kernels.quickCount'))}</span>
                <input type="number" id="utCloneCount" min="1" max="10" value="2" />
              </label>
              <label class="avk-field">
                <span>${escHtml(t('kernels.quickPrefix'))}</span>
                <input type="text" id="utNamePrefix" value="${escHtml(defaultBrowser ? `${defaultBrowser.name.split('(')[0].trim()} 多开` : '多开化身')}" />
              </label>
            </div>

            <div id="utCustomExeWrap" ${orderedBrowsers.length > 0 ? 'hidden' : ''}>
              <label class="avk-field">
                <span>${escHtml(t('kernels.quickCustomExeLabel'))}</span>
                <input type="text" class="avk-mono" id="utCustomExePath" placeholder="${escHtml(t('kernels.quickCustomExePlaceholder'))}" />
              </label>
            </div>

            <div class="avk-form-grid-2">
              <label class="avk-field">
                <span>${escHtml(t('kernels.quickMobile'))}</span>
                <select id="utUaPreset">
                  ${MOBILE_UA_PRESETS.map((pr) => `<option value="${escHtml(pr.id)}">${escHtml(t(pr.labelKey))}</option>`).join('')}
                </select>
              </label>
              <div class="avk-field">
                <span>${escHtml(t('kernels.quickAutoRoute'))}</span>
                <input type="text" class="avk-mono" id="utRouteDomain" value="" placeholder="${escHtml(t('kernels.quickRoutePlaceholder'))}" />
                <div class="avk-suggest-strip">
                  ${QUICK_ROUTE_SUGGESTIONS.map((pat) => `
                    <button type="button" class="avk-suggest-chip" data-route-suggest="${escHtml(pat)}">${escHtml(pat)}</button>
                  `).join('')}
                  <button type="button" class="avk-suggest-chip" data-route-suggest="">${escHtml(t('kernels.quickRouteClear'))}</button>
                </div>
              </div>
            </div>

            <div class="avk-card-actions">
              <button type="button" class="avk-btn avk-btn-filled" id="utQuickRunBtn">
                ${msym('bolt')}<span>${escHtml(t('kernels.quickRunBtn'))}</span>
              </button>
              <span class="avk-chip avk-chip-subtle" id="utSelectedMeta"></span>
            </div>
          </div>

          <!-- 2. Universal Binary / Portable Folder Prober + Isolated Live Probe -->
          <div class="avk-subcard" id="universalBinaryProber">
            <h3 class="avk-subhead">${msym('query_stats')}<span>${escHtml(t('kernels.probeSubhead'))}</span></h3>
            <p class="avk-section-desc">${escHtml(t('kernels.probeDesc'))}</p>
            <div class="avk-inline-form">
              <input type="text" class="avk-mono" id="utProbePath" value="${escHtml(lastProbeInput)}" placeholder="${escHtml(t('kernels.probePathPlaceholder'))}" />
              <button type="button" class="avk-btn avk-btn-filled" id="utStaticProbeBtn">
                ${msym('search')}<span>${escHtml(t('kernels.probeStaticBtn'))}</span>
              </button>
              <button type="button" class="avk-btn avk-btn-tonal" id="utLiveProbeBtn">
                ${msym('speed')}<span>${escHtml(t('kernels.probeLiveBtn'))}</span>
              </button>
            </div>
            <div id="utProbeResultHost">${renderStaticProbeMarkup(lastProbeResult)}</div>
            <div id="utLiveProbeResultHost">${renderLiveProbeMarkup(lastLiveProbeResult)}</div>
          </div>
        </div>
      </section>

      <!-- 3. Universal Adapter Recipes & Custom Recipe Manager -->
      <section class="avk-panel" id="adapterRecipesPanel">
        <div class="avk-panel-head">
          <div>
            <h2 class="avk-panel-title">${msym('build')}<span>${escHtml(t('kernels.recipesTitle'))} (${recipes.length})</span></h2>
            <p class="avk-section-desc">${escHtml(t('kernels.recipesDesc'))}</p>
          </div>
          <div class="avk-head-actions">
            <button type="button" class="avk-btn avk-btn-filled" id="rcNewRecipeBtn">
              ${msym('add')}<span>${escHtml(t('kernels.recipesNewBtn'))}</span>
            </button>
          </div>
        </div>
        <div class="avk-seg" role="group">
          ${[
            { id: 'all', label: t('kernels.recipesCatAll') },
            { id: 'universal', label: t('kernels.recipesCatUniversal') },
            { id: 'mainstream', label: t('kernels.recipesCatMainstream') },
            { id: 'domestic', label: t('kernels.recipesCatDomestic') },
            { id: 'custom', label: t('kernels.recipesCatCustom') },
          ].map((c) => `
            <button type="button" class="avk-seg-btn ${recipeCatFilter === c.id ? 'active' : ''}" data-recipe-cat="${c.id}">
              ${escHtml(c.label)}
            </button>
          `).join('')}
        </div>
        <div id="recipeCardsHost" class="avk-lib-grid"></div>
      </section>

      <!-- Playwright One-Click Kernel Installer & Install Command -->
      <section class="avk-panel">
        <div class="avk-panel-head">
          <h2 class="avk-panel-title">${msym('download')}<span>${escHtml(t('kernels.pwSection'))}</span></h2>
          <div class="avk-seg" role="group">
            ${['all', 'chromium', 'firefox', 'webkit'].map((tg) => `
              <button type="button" class="avk-seg-btn ${pwTarget === tg ? 'active' : ''}" data-pw-target="${tg}">
                ${tg === 'all' ? escHtml(t('kernels.pwTargetAll')) : tg}
              </button>
            `).join('')}
          </div>
        </div>
        <div class="avk-inline-form">
          <input type="text" class="avk-mono" id="pwProxyUrl" placeholder="${escHtml(t('kernels.pwProxyPlaceholder'))}" />
          <button type="button" class="avk-btn avk-btn-filled" id="pwInstallBtn">${msym('rocket_launch')}<span>${escHtml(t('kernels.pwInstallBtn'))}</span></button>
        </div>
        <div class="avk-cmd-row">
          <code class="avk-cmd-code" id="pwInstallCmd">${escHtml(hint.command || '')}</code>
          <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="pwCopyCmd">${msym('content_copy')}<span>${escHtml(t('kernels.copyInstallCmd'))}</span></button>
        </div>
        <div id="pwInstallStatusHost"></div>
      </section>

      <!-- Auto-Discovered System Browser Profiles -->
      <section class="avk-panel">
        <div class="avk-panel-head">
          <div>
            <h2 class="avk-panel-title">${msym('devices')}<span>${escHtml(t('kernels.profilesTitle'))} (${discoveredProfiles.length})</span></h2>
            <p class="avk-section-desc">${escHtml(t('kernels.profilesDesc'))}</p>
          </div>
        </div>
        <div class="avk-kernel-grid">${profileCards}</div>
      </section>

      <!-- Physical Component Deconstruction & Selective Slice Transplant -->
      <div id="krDeconstructHost"></div>

      <!-- Component Library (积木库) -->
      <section class="avk-panel">
        <div class="avk-panel-head">
          <div>
            <h2 class="avk-panel-title">${msym('apps')}<span>${escHtml(t('kernels.libraryTitle'))} (${allTemplates.length})</span></h2>
            <p class="avk-section-desc">${escHtml(t('kernels.libraryDesc'))}</p>
          </div>
          <div class="avk-head-actions">
            <select id="libTargetAvatar" aria-label="${escHtml(t('kernels.libraryTargetAvatar'))}">
              ${avatars.length
                ? avatars.map((a) => `<option value="${escHtml(a.id)}">${escHtml(a.name)}</option>`).join('')
                : `<option value="">${escHtml(t('common.noData'))}</option>`}
            </select>
          </div>
        </div>
        <div class="avk-seg" role="group">
          ${[
            { id: 'all', label: t('kernels.libraryKindAll') },
            { id: 'identity', label: t('kernels.libraryKindIdentity') },
            { id: 'script', label: t('kernels.libraryKindScript') },
            { id: 'rewrite', label: t('kernels.libraryKindRewrite') },
          ].map((f) => `
            <button type="button" class="avk-seg-btn ${libFilter === f.id ? 'active' : ''}" data-lib-filter="${f.id}">${escHtml(f.label)}</button>
          `).join('')}
        </div>
        <div id="libCardsHost" class="avk-lib-grid"></div>
      </section>

      <!-- Discovered Kernels & System Browsers -->
      <section class="avk-section">
        <h2 class="avk-section-title">${msym('travel_explore')}<span>${escHtml(t('kernels.discoveredTitle'))} (${kernels.length})</span></h2>
        <div class="avk-kernel-grid">${kernelCards}</div>
      </section>

      <!-- Honest Capability Matrix -->
      <section class="avk-panel">
        <h2 class="avk-panel-title">${msym('check_circle')}<span>${escHtml(t('kernels.matrixTitle'))}</span></h2>
        <div class="avk-table-wrap">
          <table class="avk-table avk-matrix-table">
            <thead>
              <tr>
                <th>${escHtml(t('kernels.colKind'))}</th>
                <th>${escHtml(t('kernels.colIsolated'))}</th>
                <th>${escHtml(t('kernels.colHeadless'))}</th>
                <th>${escHtml(t('kernels.colCdp'))}</th>
                <th>${escHtml(t('kernels.colBidi'))}</th>
                <th>${escHtml(t('kernels.colProxy'))}</th>
                <th>${escHtml(t('kernels.colUa'))}</th>
                <th>${escHtml(t('kernels.colExt'))}</th>
                <th>${escHtml(t('kernels.colJsShield'))}</th>
                <th>${escHtml(t('kernels.colSnapshot'))}</th>
                <th>${escHtml(t('kernels.colNotes'))}</th>
              </tr>
            </thead>
            <tbody>${matrixRows}</tbody>
          </table>
        </div>
      </section>

      <!-- Protocol & Link Dispatcher -->
      <section class="avk-panel">
        <div class="avk-panel-head">
          <div>
            <h2 class="avk-panel-title">${msym('link')}<span>${escHtml(t('kernels.routesTitle'))}</span></h2>
            <p class="avk-section-desc">${escHtml(t('kernels.routesDesc'))}</p>
          </div>
          <div class="avk-head-actions">
            <button type="button" class="avk-btn avk-btn-tonal" id="rtSimChooserBtn">${msym('public')}<span>${escHtml(t('kernels.routeSimChooserBtn'))}</span></button>
            <button type="button" class="avk-btn avk-btn-filled" id="rtAddBtn">${msym('add')}<span>${escHtml(t('kernels.routeAddBtn'))}</span></button>
          </div>
        </div>

        <div class="avk-inline-form">
          <input type="text" class="avk-mono" id="rtTestUrl" value="https://example.org/share/demo123" placeholder="${escHtml(t('kernels.routeTestUrl'))}" />
          <button type="button" class="avk-btn avk-btn-tonal" id="rtTestBtn">${msym('play_arrow')}<span>${escHtml(t('kernels.routeTestBtn'))}</span></button>
        </div>
        <div id="rtTestOutput"></div>

        <div class="avk-table-wrap">
          <table class="avk-table">
            <thead><tr><th>Status</th><th>Name</th><th>Pattern</th><th>Target</th><th></th></tr></thead>
            <tbody>${routeRows}</tbody>
          </table>
        </div>

        <div class="avk-subcard">
          <h3 class="avk-subhead">${msym('vpn_key')}<span>${escHtml(t('kernels.hkcuTitle'))}</span></h3>
          <div class="avk-inline-form">
            <input type="text" class="avk-mono" id="hkcuScheme" value="avk" placeholder="${escHtml(t('kernels.hkcuScheme'))}" />
            <button type="button" class="avk-btn avk-btn-outlined" id="hkcuCheck">${escHtml(t('kernels.hkcuCheck'))}</button>
            <button type="button" class="avk-btn avk-btn-tonal" id="hkcuReg">${escHtml(t('kernels.hkcuRegister'))}</button>
            <button type="button" class="avk-btn avk-btn-text avk-btn-danger-text" id="hkcuUnreg">${escHtml(t('kernels.hkcuUnregister'))}</button>
          </div>
          <div class="avk-suggest-strip">
            <span class="avk-suggest-label">${escHtml(t('kernels.hkcuQuickSchemes'))}:</span>
            ${QUICK_HKCU_SCHEMES.map((sc) => `
              <button type="button" class="avk-suggest-chip" data-hkcu-suggest="${escHtml(sc)}">${escHtml(sc)}://</button>
            `).join('')}
          </div>
          <div id="hkcuOut" class="avk-muted"></div>
        </div>
      </section>
    </div>
  `;

  // Mount Physical Component Deconstruction & Selective Slice Transplant card
  const deconstructCtl = mountDeconstructTransplantCard(container.querySelector('#krDeconstructHost'), {
    avatars,
    runningIds,
    discoveredProfiles,
  });

  // ── 1. Universal Quick Multi-Instance Cloner Wiring ──
  const utBrowserSel = container.querySelector('#utBrowserSelect');
  const utCustomWrap = container.querySelector('#utCustomExeWrap');
  const utCustomInp = container.querySelector('#utCustomExePath');
  const utPrefixInp = container.querySelector('#utNamePrefix');
  const utUaPresetSel = container.querySelector('#utUaPreset');
  const utRouteInp = container.querySelector('#utRouteDomain');
  const utMetaEl = container.querySelector('#utSelectedMeta');

  const syncClonerSelection = (updatePrefix = false) => {
    const val = utBrowserSel?.value || '';
    const isCustom = val === '__custom__';
    if (utCustomWrap) utCustomWrap.hidden = !isCustom;
    if (isCustom) {
      if (utMetaEl) utMetaEl.textContent = `${t('kernels.recipesCatCustom')} · auto-probe`;
      if (updatePrefix && utPrefixInp) utPrefixInp.value = '便携浏览器多开';
      return;
    }
    const picked = kernels.find((k) => k.id === val);
    if (!picked) return;
    const cat = getKernelCategory(picked, recipesById);
    if (utMetaEl) {
      utMetaEl.textContent = `${categoryLabel(cat)} · ${picked.recipe_id || picked.kind}`;
    }
    if (updatePrefix && utPrefixInp) {
      utPrefixInp.value = `${picked.name.split('(')[0].trim()} 多开`;
    }
  };
  syncClonerSelection(false);
  utBrowserSel?.addEventListener('change', () => syncClonerSelection(true));

  container.querySelectorAll('[data-route-suggest]').forEach((btn) => {
    btn.addEventListener('click', () => {
      if (utRouteInp) utRouteInp.value = btn.dataset.routeSuggest || '';
    });
  });

  container.querySelector('#utQuickRunBtn')?.addEventListener('click', async () => {
    const val = utBrowserSel?.value || '';
    const count = Math.max(1, Math.min(10, Number(container.querySelector('#utCloneCount')?.value) || 2));
    const uaPreset = MOBILE_UA_PRESETS.find((x) => x.id === utUaPresetSel?.value) || MOBILE_UA_PRESETS[0];
    const routeDomain = (utRouteInp?.value || '').trim();

    let executable_path = '';
    let recipe_id = 'universal-portable-chromium';
    let source_profile_dir = undefined;
    let defaultPrefix = '多开化身';

    try {
      if (val === '__custom__') {
        const customPath = (utCustomInp?.value || '').trim();
        if (!customPath) return showToast(t('kernels.probePathRequired'), 'warn');
        const probed = await pumenCall('takeover.probe_binary', { path: customPath });
        executable_path = probed.executable_path || customPath;
        if (probed.matched_recipe_id && recipesById.has(probed.matched_recipe_id)) {
          recipe_id = probed.matched_recipe_id;
        } else if (probed.synthesized_recipe) {
          const savedRec = await pumenCall('recipe.upsert', { recipe: probed.synthesized_recipe });
          recipe_id = savedRec.id || probed.synthesized_recipe.id;
        }
        defaultPrefix = (executable_path.split(/[\\/]/).pop() || 'custom').replace(/\.exe$/i, '');
      } else {
        const picked = kernels.find((k) => k.id === val);
        if (!picked) return;
        executable_path = picked.executable_path;
        recipe_id = picked.recipe_id || 'universal-portable-chromium';
        const matchedProf = discoveredProfiles.find(
          (pr) => inferRecipeForProfile(pr, kernels).recipeId === recipe_id || pr.kernel_kind === picked.kind
        );
        source_profile_dir = matchedProf?.profile_dir || undefined;
        defaultPrefix = picked.name.split('(')[0].trim();
      }

      const prefix = (utPrefixInp?.value || '').trim() || defaultPrefix;
      let base = await pumenCall('takeover.create', {
        name: count === 1 ? prefix : `${prefix}-01`,
        executable_path,
        recipe_id,
        source_profile_dir,
        copy_components: source_profile_dir ? ['bookmarks'] : [],
        mobile_emulation: Boolean(uaPreset.mobile),
      });

      // Apply exact selected Mobile UA preset before cloning so every clone inherits it cleanly.
      if (uaPreset.mobile && uaPreset.ua) {
        base.identity = {
          ...(base.identity || {}),
          user_agent: uaPreset.ua,
          is_mobile: true,
          sync_client_hints: true,
          platform: uaPreset.platform || 'Linux armv8l',
          viewport_width: uaPreset.w || 390,
          viewport_height: uaPreset.h || 844,
          device_scale_factor: uaPreset.dpr || 3.0,
        };
        const existingRules = Array.isArray(base.network?.rewrite_rules) ? base.network.rewrite_rules : [];
        const filteredRules = existingRules.filter((r) => !(r.set_request_headers && r.set_request_headers['User-Agent']));
        filteredRules.unshift({
          id: `ua-preset-${uaPreset.id}`,
          name: `${t(uaPreset.labelKey)} UA`,
          enabled: true,
          url_pattern: '*',
          set_request_headers: { 'User-Agent': uaPreset.ua },
          remove_request_headers: [],
          set_response_headers: {},
          replace_status: null,
          replace_content_type: null,
          replace_body: null,
          body_find: null,
          body_replace: null,
          disable_cache: false,
        });
        base.network = {
          ...(base.network || {}),
          use_local_proxy: true,
          rewrite_rules: filteredRules,
        };
        base = await pumenCall('avatar.upsert', { profile: base });
      }

      if (count > 1) {
        await pumenCall('avatar.batch_clone', {
          source_avatar_id: base.id,
          count: count - 1,
          name_prefix: `${prefix}-副本`,
          copy_data: true,
        });
      }

      if (routeDomain) {
        await pumenCall('route.upsert', {
          name: `${routeDomain} 临选多开路由`,
          enabled: true,
          priority: 15,
          scheme: 'https',
          host_pattern: routeDomain,
          path_pattern: '*',
          action: 'ask',
          target_avatar_id: null,
          auto_launch: true,
        });
      }

      showToast(t('kernels.quickDoneToast', { count }), 'success');
      renderKernels(container, ctx);
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  // ── 2. Universal Binary / Portable Folder Prober & Isolated Live Probe Wiring ──
  const probeInput = container.querySelector('#utProbePath');
  const probeResultHost = container.querySelector('#utProbeResultHost');
  const liveResultHost = container.querySelector('#utLiveProbeResultHost');

  const runLiveProbe = async (exePath, isolateEnvDirs = false) => {
    const targetPath = String(exePath || '').trim();
    if (!targetPath) return showToast(t('kernels.probePathRequired'), 'warn');
    try {
      const res = await pumenCall('takeover.live_probe', {
        executable_path: targetPath,
        isolate_env_dirs: Boolean(isolateEnvDirs),
      });
      lastLiveProbeResult = res;
      if (liveResultHost) liveResultHost.innerHTML = renderLiveProbeMarkup(res);
      showToast(
        `${t('kernels.probeLiveTitle')}: CDP=${res.cdp_available ? 'OK' : 'NO'} · ${res.duration_ms}ms`,
        res.launched ? 'success' : 'warn'
      );
    } catch (err) {
      showToast(err.message, 'error');
    }
  };

  const bindProbeResultActions = () => {
    container.querySelector('#utUseProbeTakeoverBtn')?.addEventListener('click', async () => {
      if (!lastProbeResult) return;
      let targetRecipes = recipes;
      let chosenRecipeId = lastProbeResult.matched_recipe_id || '';
      if (!chosenRecipeId && lastProbeResult.synthesized_recipe) {
        try {
          const saved = await pumenCall('recipe.upsert', { recipe: lastProbeResult.synthesized_recipe });
          chosenRecipeId = saved.id || lastProbeResult.synthesized_recipe.id;
          targetRecipes = await pumenCall('recipe.list').catch(() => [...recipes, saved]);
        } catch (err) {
          showToast(err.message, 'error');
          return;
        }
      }
      const exe = lastProbeResult.executable_path || lastProbeResult.input_path;
      const stem = (exe.split(/[\\/]/).pop() || 'Browser').replace(/\.exe$/i, '');
      openTakeoverWizard(ctx, targetRecipes, null, {
        name: `${stem} · 接管`,
        executablePath: exe,
        recipeId: chosenRecipeId || 'universal-portable-chromium',
        mobile: false,
      });
    });

    container.querySelector('#utSaveSynthesizedBtn')?.addEventListener('click', () => {
      if (!lastProbeResult?.synthesized_recipe) return;
      openCustomRecipeModal(ctx, lastProbeResult.synthesized_recipe, () => renderKernels(container, ctx));
    });

    container.querySelector('#utProbeResultLiveBtn')?.addEventListener('click', () => {
      if (!lastProbeResult) return;
      runLiveProbe(
        lastProbeResult.executable_path || lastProbeResult.input_path,
        Boolean(lastProbeResult.recommend_env_isolation)
      );
    });
  };
  bindProbeResultActions();

  container.querySelector('#utStaticProbeBtn')?.addEventListener('click', async () => {
    const pVal = (probeInput?.value || '').trim();
    if (!pVal) return showToast(t('kernels.probePathRequired'), 'warn');
    lastProbeInput = pVal;
    try {
      const res = await pumenCall('takeover.probe_binary', { path: pVal });
      lastProbeResult = res;
      if (probeResultHost) probeResultHost.innerHTML = renderStaticProbeMarkup(res);
      bindProbeResultActions();
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  container.querySelector('#utLiveProbeBtn')?.addEventListener('click', async () => {
    const pVal = (probeInput?.value || '').trim();
    const targetExe =
      lastProbeResult && lastProbeResult.input_path === pVal && lastProbeResult.executable_path
        ? lastProbeResult.executable_path
        : pVal;
    const isolate = lastProbeResult && lastProbeResult.input_path === pVal
      ? Boolean(lastProbeResult.recommend_env_isolation)
      : false;
    await runLiveProbe(targetExe, isolate);
  });

  // ── 3. Universal Adapter Recipes & Custom Recipe Manager Wiring ──
  const recipeHost = container.querySelector('#recipeCardsHost');
  const drawRecipes = () => {
    if (!recipeHost) return;
    const shown = recipeCatFilter === 'all'
      ? recipes
      : recipes.filter((r) => {
          const cat = getRecipeCategory(r);
          return recipeCatFilter === 'custom' ? Boolean(r.is_custom || cat === 'custom') : cat === recipeCatFilter;
        });

    if (!shown.length) {
      recipeHost.innerHTML = `<p class="avk-muted">${escHtml(t('common.noData'))}</p>`;
      return;
    }

    recipeHost.innerHTML = shown.map((rec) => {
      const cat = getRecipeCategory(rec);
      const isCustom = Boolean(rec.is_custom);
      const exes = Array.isArray(rec.detect_exe_names) ? rec.detect_exe_names : [];
      return `
        <article class="avk-lib-card avk-status-card" data-tone="${isCustom ? 'primary' : rec.verification_status === 'verified' ? 'success' : 'warn'}" data-recipe-card="${escHtml(rec.id)}">
          <div class="avk-compact-item-head">
            <strong class="avk-compact-item-title" title="${escHtml(rec.name)}">${escHtml(rec.name)}</strong>
            <span class="avk-chip ${categoryChipClass(cat)}">${escHtml(categoryLabel(cat))}</span>
          </div>
          <div class="avk-recipe-flags">
            ${isCustom ? `<span class="avk-chip avk-chip-primary">${escHtml(t('kernels.recipesCustomBadge'))}</span>` : ''}
            <span class="avk-chip avk-chip-subtle">${escHtml(rec.kernel_kind || 'external_chromium')}</span>
            ${rec.user_data_dir_flag ? `<span class="avk-mono-badge">${escHtml(rec.user_data_dir_flag)}</span>` : ''}
            ${rec.cdp_port_flag ? `<span class="avk-mono-badge">CDP</span>` : ''}
            ${rec.isolate_env_dirs ? `<span class="avk-mono-badge">Env隔离</span>` : ''}
            ${rec.recommend_local_proxy ? `<span class="avk-mono-badge">微代理</span>` : ''}
            ${exes.slice(0, 2).map((e) => `<span class="avk-mono-badge">${escHtml(e)}</span>`).join('')}
          </div>
          <p class="avk-lib-card-desc">${escHtml(rec.description || rec.notes || '')}</p>
          <div class="avk-card-actions">
            <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" data-use-recipe="${escHtml(rec.id)}">
              ${msym('swap_horiz')}<span>${escHtml(t('kernels.recipesUseBtn'))}</span>
            </button>
            ${isCustom ? `
              <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" data-edit-recipe="${escHtml(rec.id)}" aria-label="${escHtml(t('common.edit'))}" title="${escHtml(t('common.edit'))}">
                ${msym('edit')}
              </button>
              <button type="button" class="avk-btn avk-btn-text avk-btn-danger-text avk-btn-sm" data-del-recipe="${escHtml(rec.id)}" aria-label="${escHtml(t('common.remove'))}" title="${escHtml(t('common.remove'))}">
                ${msym('delete')}
              </button>
            ` : ''}
          </div>
        </article>
      `;
    }).join('');

    recipeHost.querySelectorAll('[data-use-recipe]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const rec = recipes.find((r) => r.id === btn.dataset.useRecipe);
        if (!rec) return;
        const matchedKernel = kernels.find((k) => k.recipe_id === rec.id) || null;
        const defaultExe = matchedKernel?.executable_path || (rec.default_install_paths && rec.default_install_paths[0]) || '';
        openTakeoverWizard(ctx, recipes, matchedKernel, {
          name: `${rec.name.split('（')[0].split('(')[0].trim()} · 接管`,
          recipeId: rec.id,
          executablePath: defaultExe,
          mobile: false,
        });
      });
    });

    recipeHost.querySelectorAll('[data-edit-recipe]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const rec = recipes.find((r) => r.id === btn.dataset.editRecipe);
        if (!rec) return;
        openCustomRecipeModal(ctx, rec, () => renderKernels(container, ctx));
      });
    });

    recipeHost.querySelectorAll('[data-del-recipe]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const id = btn.dataset.delRecipe;
        try {
          await pumenCall('recipe.delete', { id });
          showToast(t('kernels.recipesDeletedToast', { id }), 'success');
          renderKernels(container, ctx);
        } catch (err) {
          showToast(err.message, 'error');
        }
      });
    });
  };
  drawRecipes();

  container.querySelectorAll('[data-recipe-cat]').forEach((btn) => {
    btn.addEventListener('click', () => {
      recipeCatFilter = btn.dataset.recipeCat;
      container.querySelectorAll('[data-recipe-cat]').forEach((b) => b.classList.toggle('active', b.dataset.recipeCat === recipeCatFilter));
      drawRecipes();
    });
  });

  container.querySelector('#rcNewRecipeBtn')?.addEventListener('click', () => {
    openCustomRecipeModal(ctx, null, () => renderKernels(container, ctx));
  });

  container.querySelectorAll('[data-deconstruct-profile]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const prof = discoveredProfiles[Number(btn.dataset.deconstructProfile)];
      if (prof?.profile_dir) {
        deconstructCtl.analyzeExternalDir(prof.profile_dir);
      }
    });
  });

  // Live Playwright Install Status Poller
  const statusHost = container.querySelector('#pwInstallStatusHost');
  const pollInstallStatus = async (taskId) => {
    if (!container.isConnected || !taskId) return;
    try {
      const res = await pumenCall('kernel.install_status', { task_id: taskId });
      const list = Array.isArray(res)
        ? res
        : Array.isArray(res?.tasks)
          ? res.tasks
          : res?.task
            ? [res.task]
            : res?.task_id || res?.id
              ? [res]
              : [];
      const task = list.find((x) => (x.task_id || x.id) === taskId) || list[0];
      if (task && statusHost) {
        statusHost.innerHTML = renderInstallStatusMarkup(task);
        const st = String(task.status || '').toLowerCase();
        if (st === 'running' || st === 'pending' || st === 'queued') {
          installPollTimer = setTimeout(() => pollInstallStatus(taskId), 1400);
        } else {
          stopInstallPolling();
          if (st === 'succeeded' || st === 'completed' || st === 'done') {
            showToast(`${t('kernels.pwStatusSucceeded')}: ${task.target || pwTarget}`, 'success');
          }
        }
      }
    } catch {
      stopInstallPolling();
    }
  };

  if (activeInstallTaskId) {
    pollInstallStatus(activeInstallTaskId);
  }

  container.querySelector('#pwInstallBtn')?.addEventListener('click', async () => {
    const proxy_url = container.querySelector('#pwProxyUrl')?.value.trim() || undefined;
    try {
      stopInstallPolling();
      const task = await pumenCall('kernel.install_start', { target: pwTarget, proxy_url });
      activeInstallTaskId = task?.task_id || task?.id || '';
      if (statusHost) statusHost.innerHTML = renderInstallStatusMarkup(task);
      showToast(`${t('kernels.pwInstallBtn')}: ${pwTarget}`, 'info');
      if (activeInstallTaskId) {
        installPollTimer = setTimeout(() => pollInstallStatus(activeInstallTaskId), 1200);
      }
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  // Component Library rendering & apply handler
  const libHost = container.querySelector('#libCardsHost');
  const drawLibrary = () => {
    if (!libHost) return;
    const shown = libFilter === 'all' ? allTemplates : allTemplates.filter((x) => x.kind === libFilter);
    if (!shown.length) {
      libHost.innerHTML = `<p class="avk-muted">${escHtml(t('common.noData'))}</p>`;
      return;
    }
    libHost.innerHTML = shown.map((tpl) => `
      <article class="avk-lib-card avk-status-card" data-tone="${tpl.kind === 'identity' ? 'primary' : tpl.kind === 'script' ? 'success' : 'warn'}">
        <div class="avk-compact-item-head">
          <strong class="avk-compact-item-title">${escHtml(tpl.name)}</strong>
          <span class="avk-chip avk-chip-subtle">${escHtml(tpl.kind)}</span>
        </div>
        <p class="avk-lib-card-desc">${escHtml(tpl.description || '')}</p>
        <div class="avk-card-actions">
          <span class="avk-chip ${tpl.builtin ? 'avk-chip-primary' : 'avk-chip-subtle'}">${escHtml(tpl.builtin ? t('kernels.libraryBuiltin') : t('kernels.libraryCustom'))}</span>
          <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" data-lib-apply="${escHtml(tpl.id)}" ${avatars.length ? '' : 'disabled'}>
            ${msym('auto_awesome')}<span>${escHtml(t('kernels.libraryApplyBtn'))}</span>
          </button>
          ${!tpl.builtin ? `<button type="button" class="avk-btn avk-btn-text avk-btn-danger-text avk-btn-sm" data-lib-del="${escHtml(tpl.id)}">${msym('delete')}</button>` : ''}
        </div>
      </article>
    `).join('');

    libHost.querySelectorAll('[data-lib-apply]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const avatar_id = container.querySelector('#libTargetAvatar')?.value;
        const template_id = btn.dataset.libApply;
        if (!avatar_id) return showToast('Select target avatar first', 'warn');
        try {
          const tpl = allTemplates.find((x) => x.id === template_id);
          await pumenCall('library.apply', { avatar_id, template_id });
          showToast(t('editor.templateApplied', { name: tpl ? tpl.name : template_id }), 'success');
        } catch (err) {
          showToast(err.message, 'error');
        }
      });
    });

    libHost.querySelectorAll('[data-lib-del]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        try {
          await pumenCall('library.delete', { id: btn.dataset.libDel });
          renderKernels(container, ctx);
        } catch (err) {
          showToast(err.message, 'error');
        }
      });
    });
  };
  drawLibrary();

  container.querySelectorAll('[data-lib-filter]').forEach((btn) => {
    btn.addEventListener('click', () => {
      libFilter = btn.dataset.libFilter;
      container.querySelectorAll('[data-lib-filter]').forEach((b) => b.classList.toggle('active', b.dataset.libFilter === libFilter));
      drawLibrary();
    });
  });

  container.querySelector('#krRescan')?.addEventListener('click', () => renderKernels(container, ctx));
  container.querySelector('#krOpenWizard')?.addEventListener('click', () => openTakeoverWizard(ctx, recipes, null, null));

  container.querySelectorAll('[data-takeover-kernel]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const k = kernels.find((x) => x.id === btn.dataset.takeoverKernel);
      openTakeoverWizard(ctx, recipes, k || null, null);
    });
  });

  container.querySelectorAll('[data-takeover-profile]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const prof = discoveredProfiles[Number(btn.dataset.takeoverProfile)];
      if (!prof) return;
      const inferred = inferRecipeForProfile(prof, kernels);
      openTakeoverWizard(ctx, recipes, inferred.kernel, {
        name: `${prof.browser_name} · 接管`,
        recipeId: inferred.recipeId,
        sourceDir: prof.profile_dir,
        mobile: inferred.mobile,
        inspection: prof.inspection,
      });
    });
  });

  container.querySelectorAll('[data-pw-target]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      pwTarget = btn.dataset.pwTarget;
      const h = await pumenCall('kernel.install_hint', { target: pwTarget }).catch(() => ({ command: '' }));
      const codeEl = container.querySelector('#pwInstallCmd');
      if (codeEl) codeEl.textContent = h.command || '';
      container.querySelectorAll('[data-pw-target]').forEach((b) => b.classList.toggle('active', b.dataset.pwTarget === pwTarget));
    });
  });

  container.querySelector('#pwCopyCmd')?.addEventListener('click', () => {
    const cmd = container.querySelector('#pwInstallCmd')?.textContent || '';
    copyText(cmd, t('common.copied'));
  });

  // Protocol routes & Demo Link Chooser trigger
  container.querySelector('#rtSimChooserBtn')?.addEventListener('click', () => {
    if (typeof ctx.triggerDemoLinkChooser === 'function') {
      const urlVal = container.querySelector('#rtTestUrl')?.value.trim() || '';
      ctx.triggerDemoLinkChooser(urlVal);
    }
  });

  container.querySelector('#rtTestBtn')?.addEventListener('click', async () => {
    const url = container.querySelector('#rtTestUrl').value.trim();
    const out = container.querySelector('#rtTestOutput');
    if (!url) return;
    try {
      const res = await pumenCall('route.dispatch', { url });
      out.innerHTML = `<div class="avk-callout avk-status-card" data-tone="${res.action === 'unmatched' ? 'warn' : 'success'}">
        <pre class="avk-code-box">${escHtml(JSON.stringify(res, null, 2))}</pre>
      </div>`;
      if (res.action === 'ask_chooser' && typeof ctx.openIncomingLinkChooser === 'function') {
        ctx.openIncomingLinkChooser({
          pending_id: res.pending_id || `ask-${Date.now()}`,
          url: res.url || url,
          matched_rule: res.matched_rule?.name || res.matched_rule || '',
          candidates: res.candidates,
        });
      }
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  container.querySelector('#rtAddBtn')?.addEventListener('click', () => openAddRouteModal(ctx, avatars, () => renderKernels(container, ctx)));

  container.querySelectorAll('[data-del-route]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      await pumenCall('route.delete', { id: btn.dataset.delRoute }).catch((e) => showToast(e.message, 'error'));
      renderKernels(container, ctx);
    });
  });

  // HKCU opt-in (open for ANY scheme + quick suggestion chips)
  const hkcuOut = container.querySelector('#hkcuOut');
  const hkcuSchemeInp = container.querySelector('#hkcuScheme');
  const getScheme = () => hkcuSchemeInp.value.trim();

  container.querySelectorAll('[data-hkcu-suggest]').forEach((btn) => {
    btn.addEventListener('click', () => {
      if (hkcuSchemeInp) hkcuSchemeInp.value = btn.dataset.hkcuSuggest || '';
    });
  });

  container.querySelector('#hkcuCheck')?.addEventListener('click', async () => {
    try {
      const st = await pumenCall('protocol.status', { scheme: getScheme() });
      hkcuOut.textContent = `${st.scheme}:// -> ${st.registered ? `REGISTERED (${st.command})` : 'Not registered'}`;
    } catch (err) { showToast(err.message, 'error'); }
  });
  container.querySelector('#hkcuReg')?.addEventListener('click', async () => {
    try {
      const st = await pumenCall('protocol.register', { scheme: getScheme() });
      hkcuOut.textContent = `${st.scheme}:// -> REGISTERED (${st.command})`;
      showToast(`${st.scheme}:// registered (HKCU)`, 'success');
    } catch (err) { showToast(err.message, 'error'); }
  });
  container.querySelector('#hkcuUnreg')?.addEventListener('click', async () => {
    try {
      const sc = getScheme();
      await pumenCall('protocol.unregister', { scheme: sc });
      hkcuOut.textContent = `${sc}:// -> Unregistered`;
      showToast(`${sc}:// unregistered`, 'success');
    } catch (err) { showToast(err.message, 'error'); }
  });
}

function renderProfileInspectHtml(info) {
  if (!info) return '';
  return `
    <div class="avk-callout avk-status-card" data-tone="${info.has_abe_key ? 'warn' : 'success'}">
      ${msym(info.has_abe_key ? 'warning' : 'check_circle')}
      <div>
        <p>${escHtml(t('kernels.inspectSummary', {
          kind: info.detected_kind,
          bookmarks: info.bookmark_count,
          exts: (info.extension_ids || []).length,
          total: formatBytes(info.total_bytes),
          cache: formatBytes(info.cache_bytes),
        }))}</p>
        ${info.has_abe_key ? `<p class="avk-warn-text"><strong>${escHtml(t('common.warning'))}:</strong> ${escHtml(t('kernels.abeWarning'))}</p>` : ''}
      </div>
    </div>
  `;
}

function openCustomRecipeModal(ctx, existing, onSaved) {
  const isEdit = Boolean(existing && existing.is_custom && existing.id);
  const pre = existing || {};
  const exeStr = Array.isArray(pre.detect_exe_names) ? pre.detect_exe_names.join(', ') : '';

  const dlg = openOverlay({
    title: isEdit ? t('kernels.recipeModalEditTitle', { name: pre.name || pre.id }) : t('kernels.recipeModalNewTitle'),
    variant: 'modal',
    closeLabel: t('common.close'),
    bodyHtml: `
      <div class="avk-stack-sm">
        <div class="avk-recipe-modal-grid">
          <label class="avk-field">
            <span>${escHtml(t('kernels.recipeFieldId'))}</span>
            <input type="text" class="avk-mono" id="rcId" value="${escHtml(pre.id || '')}" placeholder="my-portable-browser" ${isEdit ? 'readonly' : ''} />
          </label>
          <label class="avk-field">
            <span>${escHtml(t('kernels.recipeFieldName'))}</span>
            <input type="text" id="rcName" value="${escHtml(pre.name || '')}" placeholder="我的便携浏览器" />
          </label>
          <label class="avk-field">
            <span>${escHtml(t('kernels.recipeFieldKind'))}</span>
            <select id="rcKind">
              ${['external_chromium', 'chromium', 'electron', 'gecko', 'webkit', 'custom'].map((k) => `
                <option value="${k}" ${(pre.kernel_kind || 'external_chromium') === k ? 'selected' : ''}>${k}</option>
              `).join('')}
            </select>
          </label>
          <label class="avk-field">
            <span>${escHtml(t('kernels.recipeFieldCategory'))}</span>
            <select id="rcCategory">
              ${[
                { id: 'custom', label: t('kernels.recipesCatCustom') },
                { id: 'domestic', label: t('kernels.recipesCatDomestic') },
                { id: 'mainstream', label: t('kernels.recipesCatMainstream') },
                { id: 'universal', label: t('kernels.recipesCatUniversal') },
              ].map((c) => `
                <option value="${c.id}" ${(pre.category || 'custom') === c.id ? 'selected' : ''}>${escHtml(c.label)}</option>
              `).join('')}
            </select>
          </label>
          <label class="avk-field avk-span-full">
            <span>${escHtml(t('kernels.recipeFieldExeNames'))}</span>
            <input type="text" class="avk-mono" id="rcExeNames" value="${escHtml(exeStr)}" placeholder="mybrowser.exe, browser.exe" />
          </label>
          <label class="avk-field">
            <span>${escHtml(t('kernels.recipeFieldDataFlag'))}</span>
            <input type="text" class="avk-mono" id="rcDataFlag" value="${escHtml(pre.user_data_dir_flag ?? '--user-data-dir')}" />
          </label>
          <label class="avk-field">
            <span>${escHtml(t('kernels.recipeFieldCdpFlag'))}</span>
            <input type="text" class="avk-mono" id="rcCdpFlag" value="${escHtml(pre.cdp_port_flag ?? '--remote-debugging-port')}" />
          </label>
          <label class="avk-field avk-span-full">
            <span>${escHtml(t('kernels.recipeFieldMobileUa'))}</span>
            <input type="text" class="avk-mono" id="rcMobileUa" value="${escHtml(pre.default_mobile_ua || '')}" placeholder="Mozilla/5.0 (Linux; Android 14; Pixel 8) ..." />
          </label>
        </div>

        <label class="avk-toggle-row">
          <input type="checkbox" id="rcIsolateEnv" ${pre.isolate_env_dirs ? 'checked' : ''} />
          <span>${escHtml(t('kernels.recipeFieldIsolateEnv'))}</span>
        </label>
        <label class="avk-toggle-row">
          <input type="checkbox" id="rcLocalProxy" ${pre.recommend_local_proxy ? 'checked' : ''} />
          <span>${escHtml(t('kernels.recipeFieldLocalProxy'))}</span>
        </label>

        <label class="avk-field">
          <span>${escHtml(t('kernels.recipeFieldNotes'))}</span>
          <textarea id="rcNotes" rows="2">${escHtml(pre.notes || pre.description || '')}</textarea>
        </label>
      </div>
    `,
    footerHtml: `
      <button type="button" class="avk-btn avk-btn-text" data-rc-cancel>${escHtml(t('common.cancel'))}</button>
      <button type="button" class="avk-btn avk-btn-filled" data-rc-save>${msym('add')}<span>${escHtml(t('common.save'))}</span></button>
    `,
  });

  dlg.footer.querySelector('[data-rc-cancel]')?.addEventListener('click', () => dlg.close());
  dlg.footer.querySelector('[data-rc-save]')?.addEventListener('click', async () => {
    const rawId = (dlg.body.querySelector('#rcId')?.value || '').trim();
    const name = (dlg.body.querySelector('#rcName')?.value || '').trim();
    const id = rawId || `custom-${Date.now().toString(36)}`;
    if (!name) return showToast('Recipe name is required', 'warn');

    const kernel_kind = dlg.body.querySelector('#rcKind')?.value || 'external_chromium';
    const category = dlg.body.querySelector('#rcCategory')?.value || 'custom';
    const detect_exe_names = (dlg.body.querySelector('#rcExeNames')?.value || '')
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    const dataFlag = (dlg.body.querySelector('#rcDataFlag')?.value || '').trim();
    const cdpFlag = (dlg.body.querySelector('#rcCdpFlag')?.value || '').trim();
    const mobileUa = (dlg.body.querySelector('#rcMobileUa')?.value || '').trim();
    const isolate_env_dirs = Boolean(dlg.body.querySelector('#rcIsolateEnv')?.checked);
    const recommend_local_proxy = Boolean(dlg.body.querySelector('#rcLocalProxy')?.checked);
    const notes = (dlg.body.querySelector('#rcNotes')?.value || '').trim();

    const recipe = {
      id,
      name,
      kernel_kind,
      category,
      is_custom: true,
      description: notes || `${name} (${kernel_kind})`,
      verification_status: 'experimental',
      detect_exe_names,
      default_install_paths: Array.isArray(pre.default_install_paths) ? pre.default_install_paths : [],
      user_data_dir_flag: dataFlag || null,
      cdp_port_flag: cdpFlag || null,
      proxy_flag: kernel_kind === 'gecko' ? null : '--proxy-server',
      ua_flag: kernel_kind === 'gecko' ? null : '--user-agent',
      extra_args: kernel_kind === 'gecko' ? ['-no-remote'] : ['--no-first-run'],
      isolate_env_dirs,
      recommend_local_proxy,
      recommend_tier2_hook: false,
      associated_schemes: ['http', 'https'],
      default_mobile_ua: mobileUa || null,
      notes,
    };

    try {
      await pumenCall('recipe.upsert', { recipe });
      showToast(t('kernels.recipesSavedToast', { name }), 'success');
      dlg.close();
      if (typeof onSaved === 'function') onSaved();
    } catch (err) {
      showToast(err.message, 'error');
    }
  });
}

function openTakeoverWizard(ctx, recipes, kernel, prefill = null) {
  const defaultRecipeId = prefill?.recipeId || kernel?.recipe_id || (recipes[0] && recipes[0].id) || 'universal-portable-chromium';
  const defaultExe = prefill?.executablePath || kernel?.executable_path || '';
  const defaultName = prefill?.name || (kernel ? `${kernel.name} · 接管` : '接管化身');
  const defaultSourceDir = prefill?.sourceDir || '';
  const defaultMobile = prefill?.mobile ?? false;

  const dlg = openOverlay({
    title: t('kernels.wizardTitle'),
    variant: 'modal-lg',
    closeLabel: t('common.close'),
    bodyHtml: `
      <div class="avk-stack-md">
        <div class="avk-form-grid-2">
          <label class="avk-field">
            <span>${escHtml(t('kernels.wizardName'))}</span>
            <input type="text" id="tkName" value="${escHtml(defaultName)}" />
          </label>
          <label class="avk-field">
            <span>${escHtml(t('kernels.wizardRecipe'))}</span>
            <select id="tkRecipe">
              ${recipes.map((r) => `<option value="${escHtml(r.id)}" ${r.id === defaultRecipeId ? 'selected' : ''}>[${escHtml(categoryLabel(getRecipeCategory(r)))}] ${escHtml(r.name)}</option>`).join('')}
            </select>
          </label>
          <label class="avk-field avk-span-full">
            <span>${escHtml(t('kernels.wizardExe'))}</span>
            <input type="text" class="avk-mono" id="tkExe" value="${escHtml(defaultExe)}" placeholder="C:\\Program Files\\...\\browser.exe" />
          </label>
        </div>

        <div id="tkRecipeNote" class="avk-callout avk-status-card" data-tone="primary"></div>

        <label class="avk-toggle-row">
          <input type="checkbox" id="tkMobile" ${defaultMobile ? 'checked' : ''} />
          <span>${escHtml(t('kernels.wizardMobile'))}</span>
        </label>

        <div class="avk-subcard">
          <label class="avk-field">
            <span>${escHtml(t('kernels.wizardSourceDir'))}</span>
            <div class="avk-inline-form">
              <input type="text" class="avk-mono" id="tkSourceDir" value="${escHtml(defaultSourceDir)}" placeholder="C:\\Users\\...\\AppData\\Local\\Google\\Chrome\\User Data" />
              <button type="button" class="avk-btn avk-btn-tonal" id="tkInspectBtn">${msym('search')}<span>${escHtml(t('kernels.wizardInspectBtn'))}</span></button>
            </div>
          </label>
          <div id="tkInspectOut">${prefill?.inspection ? renderProfileInspectHtml(prefill.inspection) : ''}</div>
          <div class="avk-check-grid">
            ${['bookmarks', 'cookies', 'extensions', 'storage', 'home'].map((c) => `
              <label class="avk-inline-check"><input type="checkbox" name="tk_comp" value="${c}" ${c === 'bookmarks' ? 'checked' : ''} /><span>${c}</span></label>
            `).join('')}
          </div>
        </div>
      </div>
    `,
    footerHtml: `
      <button type="button" class="avk-btn avk-btn-text" data-tk-cancel>${escHtml(t('common.cancel'))}</button>
      <button type="button" class="avk-btn avk-btn-filled" data-tk-create>${msym('swap_horiz')}<span>${escHtml(t('kernels.wizardCreateBtn'))}</span></button>
    `,
  });

  const recipeSelect = dlg.body.querySelector('#tkRecipe');
  const noteEl = dlg.body.querySelector('#tkRecipeNote');
  const updateNote = () => {
    const r = recipes.find((x) => x.id === recipeSelect.value);
    if (!r) return;
    noteEl.innerHTML = `${msym('info')}<div><strong>${escHtml(r.name)}</strong><p>${escHtml(r.description || '')}</p><p class="avk-muted">${escHtml(r.notes || '')}</p></div>`;
  };
  recipeSelect.addEventListener('change', updateNote);
  updateNote();

  dlg.body.querySelector('#tkInspectBtn')?.addEventListener('click', async () => {
    const dir = dlg.body.querySelector('#tkSourceDir').value.trim();
    const out = dlg.body.querySelector('#tkInspectOut');
    if (!dir) return showToast('Enter a profile directory path first', 'warn');
    try {
      const info = await pumenCall('takeover.inspect', { dir });
      out.innerHTML = renderProfileInspectHtml(info);
    } catch (err) { showToast(err.message, 'error'); }
  });

  dlg.footer.querySelector('[data-tk-cancel]')?.addEventListener('click', () => dlg.close());
  dlg.footer.querySelector('[data-tk-create]')?.addEventListener('click', async () => {
    const name = dlg.body.querySelector('#tkName').value.trim();
    const executable_path = dlg.body.querySelector('#tkExe').value.trim();
    const recipe_id = recipeSelect.value;
    const source_profile_dir = dlg.body.querySelector('#tkSourceDir').value.trim() || undefined;
    const mobile_emulation = dlg.body.querySelector('#tkMobile').checked;
    const copy_components = source_profile_dir
      ? [...dlg.body.querySelectorAll('input[name="tk_comp"]:checked')].map((el) => el.value)
      : [];
    if (!name || !executable_path) return showToast('Name & executable path required', 'warn');
    try {
      const created = await pumenCall('takeover.create', {
        name,
        executable_path,
        recipe_id,
        source_profile_dir,
        copy_components,
        mobile_emulation,
      });
      showToast(t('avatars.savedToast', { name: created.name }), 'success');
      dlg.close();
      ctx.navigate('avatars');
    } catch (err) { showToast(err.message, 'error'); }
  });
}

function openAddRouteModal(ctx, avatars, onSaved) {
  const dlg = openOverlay({
    title: t('kernels.routeAddBtn'),
    variant: 'modal',
    closeLabel: t('common.close'),
    bodyHtml: `
      <div class="avk-form-grid-2">
        <label class="avk-field avk-span-full"><span>Rule Name</span><input type="text" id="rName" placeholder="${escHtml(t('kernels.routeNamePlaceholder'))}" /></label>
        <label class="avk-field"><span>Scheme</span><input type="text" class="avk-mono" id="rScheme" value="https" /></label>
        <label class="avk-field"><span>Priority</span><input type="number" id="rPriority" value="50" /></label>
        <label class="avk-field"><span>Host Pattern</span><input type="text" class="avk-mono" id="rHost" value="*example.com*" /></label>
        <label class="avk-field"><span>Path Pattern</span><input type="text" class="avk-mono" id="rPath" value="*" /></label>
        <label class="avk-field">
          <span>Action</span>
          <select id="rAction">
            <option value="avatar">Open in specific Avatar</option>
            <option value="ask">Prompt Chooser (ask)</option>
          </select>
        </label>
        <label class="avk-field">
          <span>Target Avatar</span>
          <select id="rTarget">
            <option value="">—</option>
            ${avatars.map((a) => `<option value="${escHtml(a.id)}">${escHtml(a.name)}</option>`).join('')}
          </select>
        </label>
      </div>
    `,
    footerHtml: `
      <button type="button" class="avk-btn avk-btn-text" data-r-cancel>${escHtml(t('common.cancel'))}</button>
      <button type="button" class="avk-btn avk-btn-filled" data-r-save>${escHtml(t('common.save'))}</button>
    `,
  });
  dlg.footer.querySelector('[data-r-cancel]')?.addEventListener('click', () => dlg.close());
  dlg.footer.querySelector('[data-r-save]')?.addEventListener('click', async () => {
    const rule = {
      name: dlg.body.querySelector('#rName').value.trim() || 'Custom Route',
      enabled: true,
      priority: Number(dlg.body.querySelector('#rPriority').value) || 100,
      scheme: dlg.body.querySelector('#rScheme').value.trim() || '*',
      host_pattern: dlg.body.querySelector('#rHost').value.trim() || '*',
      path_pattern: dlg.body.querySelector('#rPath').value.trim() || '*',
      action: dlg.body.querySelector('#rAction').value,
      target_avatar_id: dlg.body.querySelector('#rTarget').value || null,
      auto_launch: true,
    };
    try {
      await pumenCall('route.upsert', rule);
      showToast(t('common.save'), 'success');
      dlg.close();
      onSaved();
    } catch (err) { showToast(err.message, 'error'); }
  });
}
