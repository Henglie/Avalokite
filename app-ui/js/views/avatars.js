/*
 * views/avatars.js - View 2: 化身管理 (Avatars)
 * Search, Dojo/Tag/Status filters, Senju (千手) Batch Bar, Avatar Cards with live PID/RAM/CDP/Proxy badges,
 * Full 7-Component Editor Modal, Batch Create Modal, and Live State Inspector Drawer.
 */
import { pumenCall } from '../bridge.js';
import { t } from '../i18n.js';
import { msym } from '../icons.js';
import { escHtml, formatBytes, shortTime, showToast, copyText, openOverlay, confirmDialog } from '../ui-helpers.js';
import { mountDeconstructTransplantCard } from './fajuan.js';

const viewState = {
  search: '',
  dojo: '',
  tag: '',
  status: 'all',
  selectedIds: new Set(),
};

function defaultProfileTemplate() {
  return {
    id: '',
    name: '',
    dojo: '默认道场',
    tags: [],
    notes: '',
    preset: 'custom',
    kernel: {
      kind: 'chromium',
      kernel_id: null,
      executable_path: null,
      recipe_id: null,
      extra_args: [],
      env_vars: {},
      startup_urls: [],
      mote_html_path: null,
    },
    home: {
      data_dir: '',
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
      blocked_resource_types: [],
      block_private_networks: false,
      blocked_cidrs: [],
      easylist_enabled: false,
      easylist_rules: [],
      host_rate_limit_ms: 0,
      host_rate_limit_burst: 0,
      rewrite_rules: [],
    },
    identity: {
      user_agent: null,
      sync_client_hints: true,
      platform: null,
      accept_language: null,
      locale: null,
      timezone: null,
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
      geolocation: null,
      extra_headers: {},
      screen_width: null,
      screen_height: null,
      color_depth: null,
      audio_noise_seed: null,
      block_battery_api: false,
      client_rects_noise_seed: null,
      block_webrtc_js: false,
      sanitize_media_devices: false,
      deterministic_freeze: false,
      freeze_epoch_ms: null,
      freeze_seed: null,
      freeze_css_animations: false,
    },
    extensions: {
      extension_dirs: [],
      preload_scripts: [],
      inpage_devtools: false,
    },
    window: {
      mode: 'normal',
      width: 1280,
      height: 800,
      muted: false,
      gpu_accelerated: true,
      wasm_optimized: false,
      possession_tier: 'tier3_baseline',
      max_memory_mb: null,
      capture_protection: 'none',
    },
    access: {
      enable_cdp: true,
      cdp_port: 0,
      allow_mcp: true,
      metadata: {},
      cdp_gateway_enabled: true,
      idle_timeout_secs: 0,
    },
  };
}

export async function renderAvatars(container, ctx) {
  container.innerHTML = `<div class="avk-loading">${escHtml(t('common.loading'))}</div>`;

  const [data, templatesRaw] = await Promise.all([
    pumenCall('avatar.list').catch((err) => {
      showToast(err.message, 'error');
      return { avatars: [], states: [] };
    }),
    pumenCall('library.list').catch(() => []),
  ]);

  const avatars = data.avatars || [];
  const stateMap = new Map((data.states || []).map((st) => [st.avatar_id, st]));
  const runningIds = new Set((data.states || []).filter((st) => st.running).map((st) => st.avatar_id));
  const libraryTemplates = Array.isArray(templatesRaw) ? templatesRaw : (templatesRaw?.templates || []);

  // Drop stale selections for deleted avatars
  const validIds = new Set(avatars.map((a) => a.id));
  for (const sid of [...viewState.selectedIds]) {
    if (!validIds.has(sid)) viewState.selectedIds.delete(sid);
  }

  const dojos = [...new Set(avatars.map((a) => a.dojo).filter(Boolean))].sort();
  const tags = [...new Set(avatars.flatMap((a) => a.tags || []).filter(Boolean))].sort();

  const q = viewState.search.trim().toLowerCase();
  const filtered = avatars.filter((a) => {
    const st = stateMap.get(a.id);
    const isRunning = Boolean(st && st.running);
    if (viewState.dojo && a.dojo !== viewState.dojo) return false;
    if (viewState.tag && !(a.tags || []).includes(viewState.tag)) return false;
    if (viewState.status === 'running' && !isRunning) return false;
    if (viewState.status === 'stopped' && isRunning) return false;
    if (q) {
      const hay = [
        a.name,
        a.dojo,
        a.notes,
        a.kernel?.kind,
        a.network?.proxy_url,
        ...(a.tags || []),
      ].join(' ').toLowerCase();
      if (!hay.includes(q)) return false;
    }
    return true;
  });

  const selectedCount = viewState.selectedIds.size;
  const allFilteredSelected = filtered.length > 0 && filtered.every((a) => viewState.selectedIds.has(a.id));

  const cardsHtml = filtered.length
    ? filtered.map((a) => {
        const st = stateMap.get(a.id);
        const running = Boolean(st && st.running);
        const suspended = Boolean(st && st.suspended);
        const tone = running ? (suspended ? 'warn' : 'success') : 'neutral';
        const statusLabel = running ? (suspended ? t('common.suspended') : t('common.running')) : t('common.stopped');
        const checked = viewState.selectedIds.has(a.id);

        return `
          <article class="avk-card avk-avatar-card avk-status-card ${checked ? 'is-selected' : ''}" data-tone="${tone}" data-avatar-id="${escHtml(a.id)}">
            <div class="avk-avatar-head">
              <label class="avk-check-wrap">
                <input type="checkbox" data-select-avatar="${escHtml(a.id)}" ${checked ? 'checked' : ''} aria-label="${escHtml(a.name)}" />
              </label>
              <div class="avk-avatar-title-wrap">
                <div class="avk-avatar-title-row">
                  <h3 class="avk-card-title">${escHtml(a.name)}</h3>
                  <span class="avk-chip avk-chip-${tone}">● ${escHtml(statusLabel)}</span>
                </div>
                <div class="avk-avatar-meta">
                  <span class="avk-chip avk-chip-subtle">${escHtml(a.dojo || '默认道场')}</span>
                  <span class="avk-chip avk-chip-subtle">${escHtml(a.kernel?.kind || 'chromium')}</span>
                  ${a.identity?.is_mobile ? `<span class="avk-chip avk-chip-primary">${escHtml(t('avatars.badgeMobile'))}</span>` : ''}
                  ${a.network?.seclusion_offline ? `<span class="avk-chip avk-chip-warn">${escHtml(t('avatars.badgeSeclusion'))}</span>` : ''}
                  ${a.home?.ephemeral ? `<span class="avk-chip avk-chip-warn">${escHtml(t('avatars.badgeEphemeral'))}</span>` : ''}
                </div>
              </div>
            </div>

            ${a.notes ? `<p class="avk-avatar-notes">${escHtml(a.notes)}</p>` : ''}

            <div class="avk-badge-strip">
              ${running && st.pid ? `<span class="avk-mono-badge">${escHtml(t('avatars.badgePid', { pid: st.pid }))}</span>` : ''}
              ${running && st.memory_mb != null ? `<span class="avk-mono-badge">${escHtml(t('avatars.badgeRam', { ram: st.memory_mb }))}</span>` : ''}
              ${running && st.cdp_port ? `<span class="avk-mono-badge">${escHtml(t('avatars.badgeCdp', { port: st.cdp_port }))}</span>` : ''}
              ${running && st.local_proxy_port ? `<span class="avk-mono-badge">${escHtml(t('avatars.badgeProxy', { port: st.local_proxy_port }))}</span>` : ''}
              ${!running && a.network?.proxy_url ? `<span class="avk-mono-badge">${escHtml(a.network.proxy_url)}</span>` : ''}
              ${(a.tags || []).slice(0, 4).map((tg) => `<span class="avk-tag-pill">#${escHtml(tg)}</span>`).join('')}
            </div>

            <div class="avk-card-actions avk-avatar-actions">
              ${running
                ? `<button type="button" class="avk-btn avk-btn-tonal" data-act-stop="${escHtml(a.id)}">${msym('stop')}<span>${escHtml(t('common.stop'))}</span></button>`
                : `<button type="button" class="avk-btn avk-btn-filled" data-act-launch="${escHtml(a.id)}">${msym('play_arrow')}<span>${escHtml(t('common.launch'))}</span></button>`}
              ${running ? `<button type="button" class="avk-btn avk-btn-outlined" data-act-focus="${escHtml(a.id)}">${msym('open_in_full')}<span>${escHtml(t('avatars.actionFocus'))}</span></button>` : ''}
              <button type="button" class="avk-btn avk-btn-outlined" data-act-edit="${escHtml(a.id)}">${msym('edit')}<span>${escHtml(t('common.edit'))}</span></button>
              <button type="button" class="avk-btn avk-btn-tonal" data-act-inspect="${escHtml(a.id)}">${msym('query_stats')}<span>${escHtml(t('avatars.actionInspect'))}</span></button>
              ${running ? `<button type="button" class="avk-btn avk-btn-text" data-act-geek="${escHtml(a.id)}">${msym('terminal')}<span>${escHtml(t('avatars.actionGeek'))}</span></button>` : ''}
              <button type="button" class="avk-btn avk-btn-text" data-act-clone="${escHtml(a.id)}" title="${escHtml(t('common.clone'))}">${msym('content_copy')}</button>
              <button type="button" class="avk-btn avk-btn-text avk-btn-danger-text" data-act-delete="${escHtml(a.id)}" title="${escHtml(t('common.delete'))}">${msym('delete')}</button>
            </div>
          </article>
        `;
      }).join('')
    : `
      <div class="avk-empty-card">
        ${msym('devices', 'avk-empty-ico')}
        <h3>${escHtml(t('avatars.emptyTitle'))}</h3>
        <p>${escHtml(t('avatars.emptyDesc'))}</p>
      </div>
    `;

  container.innerHTML = `
    <div class="avk-view avk-view-avatars">
      <header class="avk-page-head">
        <div>
          <h1 class="avk-page-title">${msym('devices')}<span>${escHtml(t('avatars.title'))}</span></h1>
          <p class="avk-page-sub">${escHtml(t('avatars.subtitle'))}</p>
        </div>
        <div class="avk-head-actions">
          <button type="button" class="avk-btn avk-btn-filled" id="avNewBtn">${msym('add')}<span>${escHtml(t('topbar.newAvatar'))}</span></button>
          <button type="button" class="avk-btn avk-btn-tonal" id="avBatchCreateBtn">${msym('apps')}<span>${escHtml(t('avatars.batchCreate'))}</span></button>
          <button type="button" class="avk-btn avk-btn-outlined" id="avImportPackBtn">${msym('upload')}<span>${escHtml(t('avatars.importFajuan'))}</span></button>
          <button type="button" class="avk-btn avk-btn-text" id="avRefreshBtn" title="${escHtml(t('common.refresh'))}">${msym('refresh')}</button>
        </div>
      </header>

      <div class="avk-toolbar">
        <div class="avk-search-field">
          ${msym('search')}
          <input type="search" id="avSearchInput" value="${escHtml(viewState.search)}" placeholder="${escHtml(t('avatars.searchPlaceholder'))}" />
        </div>
        <select id="avDojoFilter" aria-label="${escHtml(t('avatars.filterDojo'))}">
          <option value="">${escHtml(t('avatars.filterDojo'))}: ${escHtml(t('common.all'))}</option>
          ${dojos.map((d) => `<option value="${escHtml(d)}" ${viewState.dojo === d ? 'selected' : ''}>${escHtml(d)}</option>`).join('')}
        </select>
        <select id="avTagFilter" aria-label="${escHtml(t('avatars.filterTag'))}">
          <option value="">${escHtml(t('avatars.filterTag'))}: ${escHtml(t('common.all'))}</option>
          ${tags.map((tg) => `<option value="${escHtml(tg)}" ${viewState.tag === tg ? 'selected' : ''}>#${escHtml(tg)}</option>`).join('')}
        </select>
        <select id="avStatusFilter" aria-label="${escHtml(t('avatars.filterStatus'))}">
          <option value="all" ${viewState.status === 'all' ? 'selected' : ''}>${escHtml(t('avatars.filterStatus'))}: ${escHtml(t('common.all'))}</option>
          <option value="running" ${viewState.status === 'running' ? 'selected' : ''}>${escHtml(t('common.running'))}</option>
          <option value="stopped" ${viewState.status === 'stopped' ? 'selected' : ''}>${escHtml(t('common.stopped'))}</option>
        </select>
        <label class="avk-inline-check">
          <input type="checkbox" id="avSelectAll" ${allFilteredSelected ? 'checked' : ''} />
          <span>${escHtml(t('avatars.selectAll'))}</span>
        </label>
        <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="avArrangeTileBtn">${msym('grid_on')}<span>${escHtml(t('avatars.arrangeTileBtn'))}</span></button>
        <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="avArrangeCascadeBtn">${msym('layers')}<span>${escHtml(t('avatars.arrangeCascadeBtn'))}</span></button>
      </div>

      ${selectedCount > 0 ? `
        <div class="avk-senju-bar avk-status-card" data-tone="primary" role="region" aria-label="Senju Batch Actions">
          <div class="avk-senju-label">${msym('select_all')}<strong>${escHtml(t('avatars.selectedCount', { count: selectedCount }))}</strong></div>
          <div class="avk-senju-actions">
            <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="senjuLaunch">${msym('play_arrow')}<span>${escHtml(t('avatars.batchLaunch'))}</span></button>
            <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="senjuStop">${msym('stop')}<span>${escHtml(t('avatars.batchStop'))}</span></button>
            <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="senjuBatchClone">${msym('content_copy')}<span>${escHtml(t('avatars.batchClone'))}</span></button>
            <div class="avk-senju-tpl-group">
              <select id="senjuTplSelect" aria-label="${escHtml(t('avatars.batchApplyTplPlaceholder'))}">
                <option value="">${escHtml(t('avatars.batchApplyTplPlaceholder'))}</option>
                ${libraryTemplates.map((tpl) => `<option value="${escHtml(tpl.id)}">${escHtml(tpl.name)}</option>`).join('')}
              </select>
              <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="senjuApplyTpl">${msym('auto_awesome')}<span>${escHtml(t('avatars.batchApplyTplBtn'))}</span></button>
            </div>
            <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" data-arrange="minimize">${msym('close_fullscreen')}<span>${escHtml(t('avatars.arrangeMinimize'))}</span></button>
            <button type="button" class="avk-btn avk-btn-text avk-btn-sm" id="senjuClear">${escHtml(t('avatars.clearSelection'))}</button>
          </div>
        </div>
      ` : ''}

      <div class="avk-avatar-grid">${cardsHtml}</div>
    </div>
  `;

  // Filter bindings
  const rerender = () => renderAvatars(container, ctx);
  container.querySelector('#avSearchInput')?.addEventListener('input', (e) => {
    viewState.search = e.target.value;
    rerender();
  });
  container.querySelector('#avDojoFilter')?.addEventListener('change', (e) => {
    viewState.dojo = e.target.value;
    rerender();
  });
  container.querySelector('#avTagFilter')?.addEventListener('change', (e) => {
    viewState.tag = e.target.value;
    rerender();
  });
  container.querySelector('#avStatusFilter')?.addEventListener('change', (e) => {
    viewState.status = e.target.value;
    rerender();
  });
  container.querySelector('#avSelectAll')?.addEventListener('change', (e) => {
    if (e.target.checked) filtered.forEach((a) => viewState.selectedIds.add(a.id));
    else filtered.forEach((a) => viewState.selectedIds.delete(a.id));
    rerender();
  });

  // Top action buttons & Toolbar Window Arrange
  container.querySelector('#avNewBtn')?.addEventListener('click', () => openAvatarEditor(ctx, null));
  container.querySelector('#avBatchCreateBtn')?.addEventListener('click', () => openBatchCreateModal(ctx));
  container.querySelector('#avImportPackBtn')?.addEventListener('click', () => openQuickImportPackModal(ctx));
  container.querySelector('#avRefreshBtn')?.addEventListener('click', () => ctx.refresh());

  const runToolbarArrange = async (mode, label) => {
    try {
      const ids = viewState.selectedIds.size > 0 ? [...viewState.selectedIds] : undefined;
      const res = await pumenCall('window.arrange', { mode, ...(ids ? { avatar_ids: ids } : {}) });
      showToast(`${label}: ${res.arranged ?? 0}`, 'success');
    } catch (err) {
      showToast(err.message, 'error');
    }
  };
  container.querySelector('#avArrangeTileBtn')?.addEventListener('click', () => runToolbarArrange('tile', t('avatars.arrangeTileBtn')));
  container.querySelector('#avArrangeCascadeBtn')?.addEventListener('click', () => runToolbarArrange('cascade', t('avatars.arrangeCascadeBtn')));

  // Senju Batch Bar handlers (Wave-3 Batch Pumen Commands)
  container.querySelector('#senjuLaunch')?.addEventListener('click', async () => {
    const avatar_ids = [...viewState.selectedIds];
    try {
      const res = await pumenCall('avatar.batch_launch', { avatar_ids });
      showToast(t('avatars.batchResultToast', { action: t('avatars.batchLaunch'), ok: res.succeeded ?? 0, total: res.total ?? avatar_ids.length }), 'success');
      ctx.refresh();
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  container.querySelector('#senjuStop')?.addEventListener('click', async () => {
    const avatar_ids = [...viewState.selectedIds];
    try {
      const res = await pumenCall('avatar.batch_stop', { avatar_ids });
      showToast(t('avatars.batchResultToast', { action: t('avatars.batchStop'), ok: res.succeeded ?? 0, total: res.total ?? avatar_ids.length }), 'success');
      ctx.refresh();
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  container.querySelector('#senjuBatchClone')?.addEventListener('click', () => {
    const selectedAvatars = avatars.filter((a) => viewState.selectedIds.has(a.id));
    if (!selectedAvatars.length) return;
    openBatchCloneModal(ctx, selectedAvatars);
  });

  container.querySelector('#senjuApplyTpl')?.addEventListener('click', async () => {
    const template_id = container.querySelector('#senjuTplSelect')?.value;
    if (!template_id) return showToast(t('avatars.batchApplyTplPlaceholder'), 'warn');
    const avatar_ids = [...viewState.selectedIds];
    try {
      const res = await pumenCall('avatar.batch_apply_library', { avatar_ids, template_id });
      showToast(t('avatars.batchResultToast', { action: t('avatars.batchApplyTplBtn'), ok: res.succeeded ?? 0, total: res.total ?? avatar_ids.length }), 'success');
      ctx.refresh();
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  container.querySelectorAll('[data-arrange]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      try {
        const res = await pumenCall('window.arrange', {
          mode: btn.dataset.arrange,
          avatar_ids: [...viewState.selectedIds],
        });
        showToast(`${btn.textContent.trim()}: ${res.arranged ?? 0}`, 'success');
      } catch (err) {
        showToast(err.message, 'error');
      }
    });
  });

  container.querySelector('#senjuClear')?.addEventListener('click', () => {
    viewState.selectedIds.clear();
    rerender();
  });

  // Per-card selection & actions
  container.querySelectorAll('[data-select-avatar]').forEach((chk) => {
    chk.addEventListener('change', () => {
      const id = chk.dataset.selectAvatar;
      if (chk.checked) viewState.selectedIds.add(id);
      else viewState.selectedIds.delete(id);
      rerender();
    });
  });

  container.querySelectorAll('[data-act-focus]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      try {
        const res = await pumenCall('window.arrange', { avatar_ids: [btn.dataset.actFocus], mode: 'focus' });
        showToast(`${t('avatars.actionFocus')}: ${res.arranged ?? 1}`, 'success');
      } catch (err) {
        showToast(err.message, 'error');
      }
    });
  });

  container.querySelectorAll('[data-act-launch]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const av = avatars.find((a) => a.id === btn.dataset.actLaunch);
      try {
        await pumenCall('avatar.launch', { id: av.id });
        showToast(t('avatars.launchedToast', { name: av.name }), 'success');
        ctx.refresh();
      } catch (err) {
        showToast(err.message, 'error');
      }
    });
  });

  container.querySelectorAll('[data-act-stop]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const av = avatars.find((a) => a.id === btn.dataset.actStop);
      try {
        await pumenCall('avatar.stop', { id: av.id });
        showToast(t('avatars.stoppedToast', { name: av.name }), 'success');
        ctx.refresh();
      } catch (err) {
        showToast(err.message, 'error');
      }
    });
  });

  container.querySelectorAll('[data-act-edit]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const av = avatars.find((a) => a.id === btn.dataset.actEdit);
      if (av) openAvatarEditor(ctx, av);
    });
  });

  container.querySelectorAll('[data-act-inspect]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const av = avatars.find((a) => a.id === btn.dataset.actInspect);
      if (av) openAvatarInspector(ctx, av, stateMap.get(av.id), avatars, runningIds);
    });
  });

  container.querySelectorAll('[data-act-geek]').forEach((btn) => {
    btn.addEventListener('click', () => {
      ctx.setGeekTarget(btn.dataset.actGeek);
      ctx.navigate('geek');
    });
  });

  container.querySelectorAll('[data-act-clone]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      try {
        const cloned = await pumenCall('avatar.clone', { id: btn.dataset.actClone, copy_home_files: true });
        showToast(t('avatars.clonedToast', { name: cloned.name }), 'success');
        ctx.refresh();
      } catch (err) {
        showToast(err.message, 'error');
      }
    });
  });

  container.querySelectorAll('[data-act-delete]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const av = avatars.find((a) => a.id === btn.dataset.actDelete);
      if (!av) return;
      const ok = await confirmDialog({
        title: t('avatars.confirmDeleteTitle'),
        message: t('avatars.confirmDeleteMsg', { name: av.name }),
        confirmText: t('common.delete'),
        cancelText: t('common.cancel'),
        danger: true,
      });
      if (!ok) return;
      try {
        await pumenCall('avatar.delete', { id: av.id, delete_data_dir: true });
        viewState.selectedIds.delete(av.id);
        showToast(t('avatars.deletedToast'), 'success');
        ctx.refresh();
      } catch (err) {
        showToast(err.message, 'error');
      }
    });
  });
}

/* ───────────────────────── Full 7-Component Editor Modal ───────────────────────── */

function formatHeadersLines(obj) {
  if (!obj || typeof obj !== 'object') return '';
  return Object.entries(obj)
    .map(([k, v]) => `${k}: ${v}`)
    .join('\n');
}

function parseHeadersLines(text) {
  const out = {};
  for (const raw of String(text || '').split(/\r?\n/)) {
    const line = raw.trim();
    if (!line) continue;
    const idx = line.indexOf(':');
    if (idx <= 0) continue;
    const k = line.slice(0, idx).trim();
    const v = line.slice(idx + 1).trim();
    if (k) out[k] = v;
  }
  return out;
}

function formatHostOverridesLines(obj) {
  if (!obj || typeof obj !== 'object') return '';
  return Object.entries(obj)
    .map(([host, target]) => `${host}=${target}`)
    .join('\n');
}

function parseHostOverridesLines(text) {
  const out = {};
  for (const raw of String(text || '').split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith('#')) continue;
    const eq = line.indexOf('=');
    if (eq > 0) {
      const host = line.slice(0, eq).trim();
      const target = line.slice(eq + 1).trim();
      if (host && target) out[host] = target;
    } else {
      const parts = line.split(/\s+/);
      if (parts.length >= 2) out[parts[0].trim()] = parts[1].trim();
    }
  }
  return out;
}

function normalizeRule(rule = {}) {
  return {
    id: rule.id || `rule-${Date.now()}-${Math.random().toString(16).slice(2, 6)}`,
    name: rule.name || '',
    enabled: rule.enabled !== false,
    url_pattern: rule.url_pattern || '*',
    set_request_headers: rule.set_request_headers && typeof rule.set_request_headers === 'object' ? structuredClone(rule.set_request_headers) : {},
    remove_request_headers: Array.isArray(rule.remove_request_headers) ? [...rule.remove_request_headers] : [],
    set_response_headers: rule.set_response_headers && typeof rule.set_response_headers === 'object' ? structuredClone(rule.set_response_headers) : {},
    replace_status: rule.replace_status ?? null,
    replace_content_type: rule.replace_content_type ?? null,
    replace_body: rule.replace_body ?? null,
    body_find: rule.body_find ?? null,
    body_replace: rule.body_replace ?? null,
    disable_cache: Boolean(rule.disable_cache),
  };
}

export function openAvatarEditor(ctx, existing = null) {
  const isNew = !existing;
  const prof = existing ? structuredClone(existing) : defaultProfileTemplate();
  if (!prof.network) prof.network = defaultProfileTemplate().network;
  if (!Array.isArray(prof.network.rewrite_rules)) prof.network.rewrite_rules = [];
  if (!Array.isArray(prof.network.blocked_resource_types)) prof.network.blocked_resource_types = [];
  if (!Array.isArray(prof.network.blocked_cidrs)) prof.network.blocked_cidrs = [];
  if (!Array.isArray(prof.network.easylist_rules)) prof.network.easylist_rules = [];
  if (!prof.identity) prof.identity = defaultProfileTemplate().identity;
  if (!prof.extensions) prof.extensions = { extension_dirs: [], preload_scripts: [], inpage_devtools: false };
  if (!Array.isArray(prof.extensions.preload_scripts)) prof.extensions.preload_scripts = [];
  if (!prof.access) prof.access = defaultProfileTemplate().access;
  let scripts = structuredClone(prof.extensions.preload_scripts);
  let rewriteRules = prof.network.rewrite_rules.map((r) => normalizeRule(r));
  const blockedResSet = new Set((prof.network.blocked_resource_types || []).map((x) => String(x).toLowerCase()));
  const resourceTypes = ['image', 'stylesheet', 'font', 'media', 'beacon'];

  const tabs = [
    { id: 'kernel', label: t('editor.tab.kernel') },
    { id: 'home', label: t('editor.tab.home') },
    { id: 'network', label: t('editor.tab.network') },
    { id: 'identity', label: t('editor.tab.identity') },
    { id: 'extensions', label: t('editor.tab.extensions') },
    { id: 'window', label: t('editor.tab.window') },
    { id: 'access', label: t('editor.tab.access') },
  ];

  const dlg = openOverlay({
    title: isNew ? t('editor.titleNew') : t('editor.titleEdit', { name: prof.name }),
    subtitle: t('common.recycleHint'),
    variant: 'modal-lg',
    closeLabel: t('common.close'),
    bodyHtml: `
      <form id="avEditorForm" class="avk-editor-form">
        <div class="avk-form-grid-3 avk-editor-basics">
          <label class="avk-field">
            <span>${escHtml(t('editor.name'))}</span>
            <input type="text" name="name" required value="${escHtml(prof.name)}" placeholder="例如：开发测试化身 01" />
          </label>
          <label class="avk-field">
            <span>${escHtml(t('editor.dojo'))}</span>
            <input type="text" name="dojo" value="${escHtml(prof.dojo || '默认道场')}" />
          </label>
          <label class="avk-field">
            <span>${escHtml(t('editor.tags'))}</span>
            <input type="text" name="tags" value="${escHtml((prof.tags || []).join(', '))}" placeholder="work, mcp, dev" />
          </label>
          <label class="avk-field avk-span-full">
            <span>${escHtml(t('editor.notes'))}</span>
            <input type="text" name="notes" value="${escHtml(prof.notes || '')}" />
          </label>
        </div>

        <div class="avk-tabs" role="tablist">
          ${tabs.map((tb, idx) => `
            <button type="button" role="tab" class="avk-tab ${idx === 0 ? 'active' : ''}" aria-selected="${idx === 0}" data-ed-tab="${tb.id}">${escHtml(tb.label)}</button>
          `).join('')}
        </div>

        <!-- 1. Kernel -->
        <section class="avk-tab-pane active" data-ed-pane="kernel">
          <div class="avk-form-grid-2">
            <label class="avk-field">
              <span>${escHtml(t('editor.kernelKind'))}</span>
              <select name="kernel_kind">
                ${['chromium', 'external_chromium', 'electron', 'gecko', 'webkit', 'custom'].map((k) =>
                  `<option value="${k}" ${prof.kernel.kind === k ? 'selected' : ''}>${k}</option>`
                ).join('')}
              </select>
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.recipeId'))}</span>
              <input type="text" name="recipe_id" value="${escHtml(prof.kernel.recipe_id || '')}" placeholder="chrome-installed / edge-installed" />
            </label>
            <label class="avk-field avk-span-full">
              <span>${escHtml(t('editor.kernelPath'))}</span>
              <input type="text" class="avk-mono" name="executable_path" value="${escHtml(prof.kernel.executable_path || '')}" />
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.startupUrls'))}</span>
              <textarea name="startup_urls" rows="3" class="avk-mono">${escHtml((prof.kernel.startup_urls || []).join('\n'))}</textarea>
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.extraArgs'))}</span>
              <textarea name="extra_args" rows="3" class="avk-mono">${escHtml((prof.kernel.extra_args || []).join('\n'))}</textarea>
            </label>
            <label class="avk-field avk-span-full">
              <span>${escHtml(t('editor.motePath'))}</span>
              <input type="text" class="avk-mono" name="mote_html_path" value="${escHtml(prof.kernel.mote_html_path || '')}" />
            </label>
          </div>
        </section>

        <!-- 2. Home -->
        <section class="avk-tab-pane" data-ed-pane="home">
          <div class="avk-form-grid-2">
            <label class="avk-field avk-span-full">
              <span>${escHtml(t('editor.dataDir'))}</span>
              <input type="text" class="avk-mono" name="data_dir" value="${escHtml(prof.home.data_dir || '')}" />
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.cacheDir'))}</span>
              <input type="text" class="avk-mono" name="cache_dir" value="${escHtml(prof.home.cache_dir || '')}" />
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.downloadsDir'))}</span>
              <input type="text" class="avk-mono" name="downloads_dir" value="${escHtml(prof.home.downloads_dir || '')}" placeholder="C:\\Avalokite\\downloads" />
            </label>
            <label class="avk-field avk-span-full">
              <span>${escHtml(t('editor.takenOverFrom'))}</span>
              <input type="text" class="avk-mono" name="taken_over_from" value="${escHtml(prof.home.taken_over_from || '')}" readonly />
            </label>
            <label class="avk-toggle-row avk-span-full">
              <input type="checkbox" name="isolate_env_dirs" ${prof.home.isolate_env_dirs ? 'checked' : ''} />
              <span>${escHtml(t('editor.isolateEnvDirs'))}</span>
            </label>
            <label class="avk-toggle-row avk-span-full">
              <input type="checkbox" name="ephemeral" ${prof.home.ephemeral ? 'checked' : ''} />
              <span>${escHtml(t('editor.ephemeral'))}</span>
            </label>
          </div>
        </section>

        <!-- 3. Network -->
        <section class="avk-tab-pane" data-ed-pane="network">
          <div class="avk-form-grid-2">
            <label class="avk-field">
              <span>${escHtml(t('editor.proxyUrl'))}</span>
              <input type="text" class="avk-mono" name="proxy_url" value="${escHtml(prof.network.proxy_url || '')}" placeholder="http://127.0.0.1:10808 or socks5://..." />
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.proxyBypass'))}</span>
              <input type="text" class="avk-mono" name="proxy_bypass" value="${escHtml((prof.network.proxy_bypass || []).join(', '))}" />
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.latencyMs'))}</span>
              <input type="number" min="0" name="latency_ms" value="${escHtml(prof.network.latency_ms || 0)}" placeholder="0" />
            </label>
            <label class="avk-toggle-row">
              <input type="checkbox" name="use_local_proxy" ${prof.network.use_local_proxy ? 'checked' : ''} />
              <span>${escHtml(t('editor.useLocalProxy'))}</span>
            </label>
            <label class="avk-toggle-row">
              <input type="checkbox" name="seclusion_offline" ${prof.network.seclusion_offline ? 'checked' : ''} />
              <span>${escHtml(t('editor.seclusionOffline'))}</span>
            </label>
            <label class="avk-toggle-row">
              <input type="checkbox" name="block_webrtc_leak" ${prof.network.block_webrtc_leak ? 'checked' : ''} />
              <span>${escHtml(t('editor.blockWebrtc'))}</span>
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.hostOverrides'))}</span>
              <textarea name="host_overrides" rows="2" class="avk-mono" placeholder="api.example.com=127.0.0.1:8080">${escHtml(formatHostOverridesLines(prof.network.host_overrides))}</textarea>
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.blockedHosts'))}</span>
              <textarea name="blocked_hosts" rows="2" class="avk-mono" placeholder="*.doubleclick.net">${escHtml((prof.network.blocked_hosts || []).join('\n'))}</textarea>
            </label>
            <div class="avk-subcard avk-span-full">
              <span class="avk-field-label">${escHtml(t('editor.resourceFilterTitle'))}</span>
              <div class="avk-check-grid">
                ${resourceTypes.map((rt) => `
                  <label class="avk-inline-check">
                    <input type="checkbox" name="blocked_resource_types" value="${rt}" ${blockedResSet.has(rt) ? 'checked' : ''} />
                    <span class="avk-mono">${rt}</span>
                  </label>
                `).join('')}
              </div>
              <span class="avk-muted">${escHtml(t('editor.resourceFilterHint'))}</span>
            </div>
            <div class="avk-subcard avk-span-full">
              <label class="avk-toggle-row">
                <input type="checkbox" name="block_private_networks" ${prof.network.block_private_networks ? 'checked' : ''} />
                <span>${escHtml(t('editor.ssrfGuardToggle'))}</span>
              </label>
              <label class="avk-field">
                <span>${escHtml(t('editor.ssrfCidrs'))}</span>
                <input type="text" class="avk-mono" name="blocked_cidrs" value="${escHtml((prof.network.blocked_cidrs || []).join(', '))}" placeholder="${escHtml(t('editor.ssrfCidrsPlaceholder'))}" />
              </label>
            </div>
            <div class="avk-subcard avk-span-full">
              <span class="avk-field-label">${escHtml(t('editor.easylistTitle'))}</span>
              <label class="avk-toggle-row">
                <input type="checkbox" name="easylist_enabled" ${prof.network.easylist_enabled ? 'checked' : ''} />
                <span>${escHtml(t('editor.easylistToggle'))}</span>
              </label>
              <label class="avk-field">
                <span>${escHtml(t('editor.easylistRules'))}</span>
                <textarea name="easylist_rules" rows="2" class="avk-mono" placeholder="${escHtml(t('editor.easylistRulesPlaceholder'))}">${escHtml((prof.network.easylist_rules || []).join('\n'))}</textarea>
              </label>
            </div>
            <div class="avk-subcard avk-span-full">
              <span class="avk-field-label">${escHtml(t('editor.rateLimitTitle'))}</span>
              <div class="avk-form-grid-2">
                <label class="avk-field">
                  <span>${escHtml(t('editor.rateLimitMs'))}</span>
                  <input type="number" min="0" name="host_rate_limit_ms" value="${escHtml(prof.network.host_rate_limit_ms || 0)}" placeholder="0" />
                </label>
                <label class="avk-field">
                  <span>${escHtml(t('editor.rateLimitBurst'))}</span>
                  <input type="number" min="0" max="64" name="host_rate_limit_burst" value="${escHtml(prof.network.host_rate_limit_burst || 0)}" placeholder="1" />
                </label>
              </div>
            </div>
            <div class="avk-span-full avk-stack-sm">
              <div class="avk-panel-head">
                <span class="avk-field-label">${escHtml(t('editor.rewriteRules'))}</span>
                <div class="avk-head-actions">
                  <select id="edRewriteTplSelect" aria-label="${escHtml(t('editor.applyRewriteTpl'))}">
                    <option value="">${escHtml(t('editor.applyRewriteTpl'))}</option>
                  </select>
                  <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="edAddRule">${msym('add')}<span>${escHtml(t('editor.addRule'))}</span></button>
                </div>
              </div>
              <div id="edRulesList" class="avk-stack-sm"></div>
            </div>
          </div>
        </section>

        <!-- 4. Identity -->
        <section class="avk-tab-pane" data-ed-pane="identity">
          <div class="avk-template-bar">
            ${msym('apps')}
            <select id="edIdTplSelect" aria-label="${escHtml(t('editor.applyTemplate'))}">
              <option value="">${escHtml(t('editor.applyTemplatePlaceholder'))}</option>
            </select>
            <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="edApplyIdTpl">${msym('auto_awesome')}<span>${escHtml(t('editor.applyTemplateBtn'))}</span></button>
          </div>
          <div class="avk-form-grid-2">
            <label class="avk-field avk-span-full">
              <span>${escHtml(t('editor.userAgent'))}</span>
              <input type="text" class="avk-mono" name="user_agent" value="${escHtml(prof.identity.user_agent || '')}" />
            </label>
            <label class="avk-toggle-row">
              <input type="checkbox" name="sync_client_hints" ${prof.identity.sync_client_hints !== false ? 'checked' : ''} />
              <span>${escHtml(t('editor.syncClientHints'))}</span>
            </label>
            <label class="avk-toggle-row">
              <input type="checkbox" name="is_mobile" ${prof.identity.is_mobile ? 'checked' : ''} />
              <span>${escHtml(t('editor.isMobile'))}</span>
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.platform'))}</span>
              <input type="text" name="platform" value="${escHtml(prof.identity.platform || '')}" placeholder="Win32 / Linux armv8l" />
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.timezone'))}</span>
              <input type="text" name="timezone" value="${escHtml(prof.identity.timezone || '')}" placeholder="Asia/Shanghai" />
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.locale'))}</span>
              <input type="text" name="locale" value="${escHtml(prof.identity.locale || '')}" placeholder="zh-CN" />
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.acceptLanguage'))}</span>
              <input type="text" name="accept_language" value="${escHtml(prof.identity.accept_language || '')}" placeholder="zh-CN,zh;q=0.9,en;q=0.8" />
            </label>
            <div class="avk-field">
              <span>${escHtml(t('editor.viewport'))}</span>
              <div class="avk-inline-3">
                <input type="number" name="viewport_width" value="${escHtml(prof.identity.viewport_width ?? '')}" placeholder="1280" />
                <input type="number" name="viewport_height" value="${escHtml(prof.identity.viewport_height ?? '')}" placeholder="800" />
                <input type="number" step="0.25" name="device_scale_factor" value="${escHtml(prof.identity.device_scale_factor ?? '')}" placeholder="1.0" />
              </div>
            </div>
            <div class="avk-field">
              <span>${escHtml(t('editor.screenSize'))}</span>
              <div class="avk-inline-3">
                <input type="number" name="screen_width" value="${escHtml(prof.identity.screen_width ?? '')}" placeholder="1920" />
                <input type="number" name="screen_height" value="${escHtml(prof.identity.screen_height ?? '')}" placeholder="1080" />
                <input type="number" name="color_depth" value="${escHtml(prof.identity.color_depth ?? '')}" placeholder="24" />
              </div>
            </div>
            <div class="avk-field">
              <span>${escHtml(t('editor.geolocation'))}</span>
              <div class="avk-inline-3">
                <input type="number" step="any" name="geo_lat" value="${escHtml(prof.identity.geolocation?.latitude ?? '')}" placeholder="31.2304" />
                <input type="number" step="any" name="geo_lng" value="${escHtml(prof.identity.geolocation?.longitude ?? '')}" placeholder="121.4737" />
                <input type="number" step="any" name="geo_acc" value="${escHtml(prof.identity.geolocation?.accuracy ?? '')}" placeholder="100" />
              </div>
            </div>
            <div class="avk-field">
              <span>${escHtml(t('editor.hardware'))}</span>
              <div class="avk-inline-2">
                <input type="number" name="hardware_concurrency" value="${escHtml(prof.identity.hardware_concurrency ?? '')}" placeholder="8 CPU" />
                <input type="number" step="0.5" name="device_memory_gb" value="${escHtml(prof.identity.device_memory_gb ?? '')}" placeholder="8 GB" />
              </div>
            </div>
            <label class="avk-field">
              <span>WebGL Vendor</span>
              <input type="text" name="webgl_vendor" value="${escHtml(prof.identity.webgl_vendor || '')}" />
            </label>
            <label class="avk-field">
              <span>WebGL Renderer</span>
              <input type="text" name="webgl_renderer" value="${escHtml(prof.identity.webgl_renderer || '')}" />
            </label>
            <label class="avk-field avk-span-full">
              <span>${escHtml(t('editor.fontAllowlist'))}</span>
              <textarea name="font_allowlist" rows="2" class="avk-mono" placeholder="Segoe UI&#10;Microsoft YaHei UI">${escHtml((prof.identity.font_allowlist || []).join('\n'))}</textarea>
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.canvasSeed'))}</span>
              <input type="number" name="canvas_noise_seed" value="${escHtml(prof.identity.canvas_noise_seed ?? '')}" />
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.audioSeed'))}</span>
              <input type="number" name="audio_noise_seed" value="${escHtml(prof.identity.audio_noise_seed ?? '')}" />
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.clientRectsSeed'))}</span>
              <input type="number" name="client_rects_noise_seed" value="${escHtml(prof.identity.client_rects_noise_seed ?? '')}" />
            </label>
            <label class="avk-toggle-row">
              <input type="checkbox" name="hide_webdriver" ${prof.identity.hide_webdriver ? 'checked' : ''} />
              <span>${escHtml(t('editor.hideWebdriver'))}</span>
            </label>
            <label class="avk-toggle-row">
              <input type="checkbox" name="block_battery_api" ${prof.identity.block_battery_api ? 'checked' : ''} />
              <span>${escHtml(t('editor.blockBattery'))}</span>
            </label>
            <label class="avk-toggle-row">
              <input type="checkbox" name="block_webrtc_js" ${prof.identity.block_webrtc_js ? 'checked' : ''} />
              <span>${escHtml(t('editor.blockWebrtcJs'))}</span>
            </label>
            <label class="avk-toggle-row">
              <input type="checkbox" name="sanitize_media_devices" ${prof.identity.sanitize_media_devices ? 'checked' : ''} />
              <span>${escHtml(t('editor.sanitizeMediaDevices'))}</span>
            </label>
            <label class="avk-field avk-span-full">
              <span>${escHtml(t('editor.extraHeaders'))}</span>
              <textarea name="extra_headers" rows="2" class="avk-mono" placeholder="X-Custom-Header: value">${escHtml(formatHeadersLines(prof.identity.extra_headers))}</textarea>
            </label>
            <div class="avk-subcard avk-span-full">
              <span class="avk-field-label">${escHtml(t('editor.timeFreezeTitle'))}</span>
              <label class="avk-toggle-row">
                <input type="checkbox" name="deterministic_freeze" ${prof.identity.deterministic_freeze ? 'checked' : ''} />
                <span>${escHtml(t('editor.timeFreezeToggle'))}</span>
              </label>
              <div class="avk-form-grid-2">
                <label class="avk-field">
                  <span>${escHtml(t('editor.freezeEpochMs'))}</span>
                  <input type="number" class="avk-mono" name="freeze_epoch_ms" value="${escHtml(prof.identity.freeze_epoch_ms ?? '')}" placeholder="1700000000000" />
                </label>
                <label class="avk-field">
                  <span>${escHtml(t('editor.freezeSeed'))}</span>
                  <input type="number" class="avk-mono" name="freeze_seed" min="0" value="${escHtml(prof.identity.freeze_seed ?? '')}" placeholder="42" />
                </label>
              </div>
              <label class="avk-toggle-row">
                <input type="checkbox" name="freeze_css_animations" ${prof.identity.freeze_css_animations ? 'checked' : ''} />
                <span>${escHtml(t('editor.freezeCssAnim'))}</span>
              </label>
            </div>
          </div>
        </section>

        <!-- 5. Extensions & Preload Scripts -->
        <section class="avk-tab-pane" data-ed-pane="extensions">
          <div class="avk-form-grid-2">
            <div class="avk-subcard avk-span-full">
              <span class="avk-field-label">${escHtml(t('editor.inpageDevtoolsTitle'))}</span>
              <label class="avk-toggle-row">
                <input type="checkbox" name="inpage_devtools" ${prof.extensions.inpage_devtools ? 'checked' : ''} />
                <span>${escHtml(t('editor.inpageDevtoolsToggle'))}</span>
              </label>
              <p class="avk-muted">${escHtml(t('editor.inpageDevtoolsNote'))}</p>
            </div>
            <label class="avk-field avk-span-full">
              <span>${escHtml(t('editor.extDirs'))}</span>
              <textarea name="extension_dirs" rows="3" class="avk-mono">${escHtml((prof.extensions.extension_dirs || []).join('\n'))}</textarea>
            </label>
            <div class="avk-span-full">
              <div class="avk-panel-head">
                <span class="avk-field-label">${escHtml(t('editor.preloadScripts'))}</span>
                <button type="button" class="avk-btn avk-btn-tonal" id="edAddScript">${msym('add')}<span>${escHtml(t('editor.addScript'))}</span></button>
              </div>
              <div id="edScriptsList" class="avk-stack-sm"></div>
            </div>
          </div>
        </section>

        <!-- 6. Window & Resources -->
        <section class="avk-tab-pane" data-ed-pane="window">
          <div class="avk-form-grid-2">
            <label class="avk-field">
              <span>${escHtml(t('editor.windowMode'))}</span>
              <select name="window_mode">
                ${['normal', 'headless', 'offscreen_no_activate', 'minimized', 'maximized'].map((m) =>
                  `<option value="${m}" ${prof.window.mode === m ? 'selected' : ''}>${m}</option>`
                ).join('')}
              </select>
            </label>
            <div class="avk-field">
              <span>${escHtml(t('editor.windowSize'))}</span>
              <div class="avk-inline-2">
                <input type="number" name="window_width" value="${escHtml(prof.window.width || 1280)}" />
                <input type="number" name="window_height" value="${escHtml(prof.window.height || 800)}" />
              </div>
            </div>
            <label class="avk-field">
              <span>${escHtml(t('editor.possessionTier'))}</span>
              <select name="possession_tier">
                <option value="tier3_baseline" ${prof.window.possession_tier === 'tier3_baseline' ? 'selected' : ''}>${escHtml(t('editor.tier3'))}</option>
                <option value="tier2_hook" ${prof.window.possession_tier === 'tier2_hook' ? 'selected' : ''}>${escHtml(t('editor.tier2'))}</option>
              </select>
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.maxMemoryMb'))}</span>
              <input type="number" min="256" name="max_memory_mb" value="${escHtml(prof.window.max_memory_mb ?? '')}" placeholder="256+" />
            </label>
            <label class="avk-toggle-row"><input type="checkbox" name="muted" ${prof.window.muted ? 'checked' : ''} /><span>${escHtml(t('editor.muted'))}</span></label>
            <label class="avk-toggle-row"><input type="checkbox" name="gpu_accelerated" ${prof.window.gpu_accelerated !== false ? 'checked' : ''} /><span>${escHtml(t('editor.gpuAccel'))}</span></label>
            <label class="avk-toggle-row avk-span-full"><input type="checkbox" name="wasm_optimized" ${prof.window.wasm_optimized ? 'checked' : ''} /><span>${escHtml(t('editor.wasmOpt'))}</span></label>
          </div>
        </section>

        <!-- 7. Access (Pumen) -->
        <section class="avk-tab-pane" data-ed-pane="access">
          <div class="avk-form-grid-2">
            <label class="avk-toggle-row avk-span-full">
              <input type="checkbox" name="enable_cdp" ${prof.access.enable_cdp !== false ? 'checked' : ''} />
              <span>${escHtml(t('editor.enableCdp'))}</span>
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.cdpPort'))}</span>
              <input type="number" name="cdp_port" min="0" max="65535" value="${escHtml(prof.access.cdp_port || 0)}" />
            </label>
            <label class="avk-toggle-row">
              <input type="checkbox" name="allow_mcp" ${prof.access.allow_mcp !== false ? 'checked' : ''} />
              <span>${escHtml(t('editor.allowMcp'))}</span>
            </label>
            <label class="avk-toggle-row">
              <input type="checkbox" name="cdp_gateway_enabled" ${prof.access.cdp_gateway_enabled !== false ? 'checked' : ''} />
              <span>${escHtml(t('editor.cdpGatewayEnabled'))}</span>
            </label>
            <label class="avk-field">
              <span>${escHtml(t('editor.idleTimeoutSecs'))}</span>
              <input type="number" name="idle_timeout_secs" min="0" value="${escHtml(prof.access.idle_timeout_secs || 0)}" placeholder="0" />
            </label>
          </div>
        </section>
      </form>
    `,
    footerHtml: `
      <button type="button" class="avk-btn avk-btn-text" data-ed-cancel>${escHtml(t('common.cancel'))}</button>
      <button type="button" class="avk-btn avk-btn-filled" data-ed-save>${msym('save')}<span>${escHtml(t('common.save'))}</span></button>
    `,
  });

  // Tab switching
  dlg.body.querySelectorAll('[data-ed-tab]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const id = btn.dataset.edTab;
      dlg.body.querySelectorAll('[data-ed-tab]').forEach((b) => {
        b.classList.toggle('active', b.dataset.edTab === id);
        b.setAttribute('aria-selected', String(b.dataset.edTab === id));
      });
      dlg.body.querySelectorAll('[data-ed-pane]').forEach((pane) => {
        pane.classList.toggle('active', pane.dataset.edPane === id);
      });
    });
  });

  // Network rewrite rules editor list
  const rulesListEl = dlg.body.querySelector('#edRulesList');
  function renderRules() {
    if (!rewriteRules.length) {
      rulesListEl.innerHTML = `<p class="avk-muted">${escHtml(t('common.noData'))}</p>`;
      return;
    }
    rulesListEl.innerHTML = rewriteRules.map((rl, idx) => `
      <div class="avk-subcard" data-rl-idx="${idx}">
        <div class="avk-subcard-row">
          <label class="avk-inline-check">
            <input type="checkbox" data-ed-rl-en="${idx}" ${rl.enabled ? 'checked' : ''} />
            <input type="text" data-ed-rl-name="${idx}" value="${escHtml(rl.name)}" placeholder="Rule name" />
          </label>
          <button type="button" class="avk-btn avk-btn-text avk-btn-danger-text" data-ed-rl-del="${idx}">${msym('delete')}</button>
        </div>
        <div class="avk-rule-card-grid">
          <input type="text" class="avk-mono" data-ed-rl-pat="${idx}" value="${escHtml(rl.url_pattern)}" placeholder="*example.com*" />
          <input type="text" class="avk-mono" data-ed-rl-ua="${idx}" value="${escHtml(rl.set_request_headers?.['User-Agent'] || '')}" placeholder="Override User-Agent" />
          <input type="text" class="avk-mono avk-span-full" data-ed-rl-rem="${idx}" value="${escHtml((rl.remove_request_headers || []).join(', '))}" placeholder="${escHtml(t('editor.removeReqHeaders'))}" />
          <input type="text" class="avk-mono" data-ed-rl-find="${idx}" value="${escHtml(rl.body_find || '')}" placeholder="${escHtml(t('editor.bodyFind'))}" />
          <input type="text" class="avk-mono" data-ed-rl-rep="${idx}" value="${escHtml(rl.body_replace || '')}" placeholder="${escHtml(t('editor.bodyReplace'))}" />
        </div>
        <label class="avk-toggle-row">
          <input type="checkbox" data-ed-rl-nocache="${idx}" ${rl.disable_cache ? 'checked' : ''} />
          <span>${escHtml(t('editor.disableCache'))}</span>
        </label>
        <textarea rows="2" class="avk-mono" data-ed-rl-body="${idx}" placeholder="${escHtml(t('editor.replaceBody'))}">${escHtml(rl.replace_body || '')}</textarea>
      </div>
    `).join('');

    rulesListEl.querySelectorAll('[data-ed-rl-en]').forEach((el) => {
      el.addEventListener('change', () => { rewriteRules[Number(el.dataset.edRlEn)].enabled = el.checked; });
    });
    rulesListEl.querySelectorAll('[data-ed-rl-name]').forEach((el) => {
      el.addEventListener('input', () => { rewriteRules[Number(el.dataset.edRlName)].name = el.value; });
    });
    rulesListEl.querySelectorAll('[data-ed-rl-pat]').forEach((el) => {
      el.addEventListener('input', () => { rewriteRules[Number(el.dataset.edRlPat)].url_pattern = el.value; });
    });
    rulesListEl.querySelectorAll('[data-ed-rl-ua]').forEach((el) => {
      el.addEventListener('input', () => {
        const idx = Number(el.dataset.edRlUa);
        if (!rewriteRules[idx].set_request_headers) rewriteRules[idx].set_request_headers = {};
        if (el.value.trim()) rewriteRules[idx].set_request_headers['User-Agent'] = el.value.trim();
        else delete rewriteRules[idx].set_request_headers['User-Agent'];
      });
    });
    rulesListEl.querySelectorAll('[data-ed-rl-rem]').forEach((el) => {
      el.addEventListener('input', () => {
        rewriteRules[Number(el.dataset.edRlRem)].remove_request_headers = el.value
          .split(',')
          .map((s) => s.trim())
          .filter(Boolean);
      });
    });
    rulesListEl.querySelectorAll('[data-ed-rl-find]').forEach((el) => {
      el.addEventListener('input', () => {
        rewriteRules[Number(el.dataset.edRlFind)].body_find = el.value ? el.value : null;
      });
    });
    rulesListEl.querySelectorAll('[data-ed-rl-rep]').forEach((el) => {
      el.addEventListener('input', () => {
        rewriteRules[Number(el.dataset.edRlRep)].body_replace = el.value ? el.value : null;
      });
    });
    rulesListEl.querySelectorAll('[data-ed-rl-nocache]').forEach((el) => {
      el.addEventListener('change', () => { rewriteRules[Number(el.dataset.edRlNocache)].disable_cache = el.checked; });
    });
    rulesListEl.querySelectorAll('[data-ed-rl-body]').forEach((el) => {
      el.addEventListener('input', () => {
        rewriteRules[Number(el.dataset.edRlBody)].replace_body = el.value ? el.value : null;
      });
    });
    rulesListEl.querySelectorAll('[data-ed-rl-del]').forEach((el) => {
      el.addEventListener('click', () => {
        rewriteRules.splice(Number(el.dataset.edRlDel), 1);
        renderRules();
      });
    });
  }
  renderRules();
  dlg.body.querySelector('#edAddRule')?.addEventListener('click', () => {
    rewriteRules.push(normalizeRule({ name: `Rewrite #${rewriteRules.length + 1}` }));
    renderRules();
  });

  // Load Identity & Rewrite templates from Component Library asynchronously
  let identityTemplates = [];
  let rewriteTemplates = [];
  pumenCall('library.list').then((allTpls) => {
    const list = Array.isArray(allTpls) ? allTpls : (allTpls?.templates || []);
    identityTemplates = list.filter((x) => x.kind === 'identity');
    rewriteTemplates = list.filter((x) => x.kind === 'rewrite');

    const idSel = dlg.body.querySelector('#edIdTplSelect');
    if (idSel) {
      idSel.innerHTML = `<option value="">${escHtml(t('editor.applyTemplatePlaceholder'))}</option>` +
        identityTemplates.map((tpl) => `<option value="${escHtml(tpl.id)}">${escHtml(tpl.name)}</option>`).join('');
    }
    const rwSel = dlg.body.querySelector('#edRewriteTplSelect');
    if (rwSel) {
      rwSel.innerHTML = `<option value="">${escHtml(t('editor.applyRewriteTpl'))}</option>` +
        rewriteTemplates.map((tpl) => `<option value="${escHtml(tpl.id)}">${escHtml(tpl.name)}</option>`).join('');
    }
  }).catch(() => {});

  dlg.body.querySelector('#edRewriteTplSelect')?.addEventListener('change', (ev) => {
    const tplId = ev.target.value;
    if (!tplId) return;
    const tpl = rewriteTemplates.find((x) => x.id === tplId);
    if (tpl && tpl.payload) {
      rewriteRules.push(normalizeRule(tpl.payload));
      renderRules();
      const formEl = dlg.body.querySelector('#avEditorForm');
      const lpChk = formEl?.querySelector('[name="use_local_proxy"]');
      if (lpChk) lpChk.checked = true;
      showToast(t('editor.templateApplied', { name: tpl.name }), 'success');
    }
    ev.target.value = '';
  });

  dlg.body.querySelector('#edApplyIdTpl')?.addEventListener('click', () => {
    const sel = dlg.body.querySelector('#edIdTplSelect');
    const tpl = identityTemplates.find((x) => x.id === sel?.value);
    if (!tpl || !tpl.payload) return;
    const p = tpl.payload;
    const form = dlg.body.querySelector('#avEditorForm');
    const setVal = (name, val) => {
      const el = form.querySelector(`[name="${name}"]`);
      if (el) el.value = val == null ? '' : String(val);
    };
    const setChk = (name, val) => {
      const el = form.querySelector(`[name="${name}"]`);
      if (el) el.checked = Boolean(val);
    };
    setVal('user_agent', p.user_agent);
    setChk('sync_client_hints', p.sync_client_hints !== false);
    setChk('is_mobile', p.is_mobile);
    setVal('platform', p.platform);
    setVal('timezone', p.timezone);
    setVal('locale', p.locale);
    setVal('accept_language', p.accept_language);
    setVal('viewport_width', p.viewport_width);
    setVal('viewport_height', p.viewport_height);
    setVal('device_scale_factor', p.device_scale_factor);
    setVal('screen_width', p.screen_width);
    setVal('screen_height', p.screen_height);
    setVal('color_depth', p.color_depth);
    setVal('geo_lat', p.geolocation?.latitude ?? '');
    setVal('geo_lng', p.geolocation?.longitude ?? '');
    setVal('geo_acc', p.geolocation?.accuracy ?? '');
    setVal('hardware_concurrency', p.hardware_concurrency);
    setVal('device_memory_gb', p.device_memory_gb);
    setVal('webgl_vendor', p.webgl_vendor);
    setVal('webgl_renderer', p.webgl_renderer);
    setVal('font_allowlist', Array.isArray(p.font_allowlist) ? p.font_allowlist.join('\n') : '');
    setVal('canvas_noise_seed', p.canvas_noise_seed);
    setVal('audio_noise_seed', p.audio_noise_seed);
    setChk('hide_webdriver', p.hide_webdriver);
    setChk('block_battery_api', p.block_battery_api);
    setVal('extra_headers', formatHeadersLines(p.extra_headers));
    showToast(t('editor.templateApplied', { name: tpl.name }), 'success');
  });

  // Preload scripts editor list
  const scriptsListEl = dlg.body.querySelector('#edScriptsList');
  function renderScripts() {
    if (!scripts.length) {
      scriptsListEl.innerHTML = `<p class="avk-muted">${escHtml(t('common.noData'))}</p>`;
      return;
    }
    scriptsListEl.innerHTML = scripts.map((sc, idx) => `
      <div class="avk-subcard" data-sc-idx="${idx}">
        <div class="avk-subcard-row">
          <input type="checkbox" data-sc-enabled="${idx}" ${sc.enabled ? 'checked' : ''} />
          <input type="text" data-sc-name="${idx}" value="${escHtml(sc.name)}" placeholder="${escHtml(t('editor.scriptName'))}" />
          <button type="button" class="avk-btn avk-btn-text avk-btn-danger-text" data-sc-del="${idx}">${msym('delete')}</button>
        </div>
        <textarea rows="2" class="avk-mono" data-sc-code="${idx}" placeholder="${escHtml(t('editor.scriptCode'))}">${escHtml(sc.code)}</textarea>
      </div>
    `).join('');
    scriptsListEl.querySelectorAll('[data-sc-enabled]').forEach((el) => {
      el.addEventListener('change', () => { scripts[Number(el.dataset.scEnabled)].enabled = el.checked; });
    });
    scriptsListEl.querySelectorAll('[data-sc-name]').forEach((el) => {
      el.addEventListener('input', () => { scripts[Number(el.dataset.scName)].name = el.value; });
    });
    scriptsListEl.querySelectorAll('[data-sc-code]').forEach((el) => {
      el.addEventListener('input', () => { scripts[Number(el.dataset.scCode)].code = el.value; });
    });
    scriptsListEl.querySelectorAll('[data-sc-del]').forEach((el) => {
      el.addEventListener('click', () => {
        scripts.splice(Number(el.dataset.scDel), 1);
        renderScripts();
      });
    });
  }
  renderScripts();
  dlg.body.querySelector('#edAddScript')?.addEventListener('click', () => {
    scripts.push({ id: `ps-${Date.now()}`, name: `Script ${scripts.length + 1}`, enabled: true, code: '' });
    renderScripts();
  });

  dlg.footer.querySelector('[data-ed-cancel]')?.addEventListener('click', () => dlg.close());
  dlg.footer.querySelector('[data-ed-save]')?.addEventListener('click', async () => {
    const form = dlg.body.querySelector('#avEditorForm');
    const fd = new FormData(form);
    const strOrNull = (k) => {
      const v = String(fd.get(k) || '').trim();
      return v ? v : null;
    };
    const numOrNull = (k) => {
      const v = String(fd.get(k) || '').trim();
      if (!v) return null;
      const n = Number(v);
      return Number.isFinite(n) ? n : null;
    };
    const lines = (k) => String(fd.get(k) || '').split(/\r?\n/).map((s) => s.trim()).filter(Boolean);
    const csv = (k) => String(fd.get(k) || '').split(',').map((s) => s.trim()).filter(Boolean);

    const name = String(fd.get('name') || '').trim();
    if (!name) {
      showToast(t('editor.name'), 'warn');
      return;
    }

    const geoLat = numOrNull('geo_lat');
    const geoLng = numOrNull('geo_lng');
    const geoAcc = numOrNull('geo_acc');
    const geolocation = geoLat != null && geoLng != null
      ? { latitude: geoLat, longitude: geoLng, accuracy: geoAcc != null && geoAcc > 0 ? geoAcc : 100.0 }
      : null;

    const updated = {
      ...prof,
      id: prof.id || undefined,
      name,
      dojo: String(fd.get('dojo') || '').trim() || '默认道场',
      tags: csv('tags'),
      notes: String(fd.get('notes') || '').trim(),
      kernel: {
        ...prof.kernel,
        kind: String(fd.get('kernel_kind') || 'chromium'),
        recipe_id: strOrNull('recipe_id'),
        executable_path: strOrNull('executable_path'),
        startup_urls: lines('startup_urls'),
        extra_args: lines('extra_args'),
        mote_html_path: strOrNull('mote_html_path'),
      },
      home: {
        ...prof.home,
        data_dir: String(fd.get('data_dir') || '').trim(),
        cache_dir: strOrNull('cache_dir'),
        downloads_dir: strOrNull('downloads_dir'),
        isolate_env_dirs: form.querySelector('[name="isolate_env_dirs"]').checked,
        ephemeral: form.querySelector('[name="ephemeral"]').checked,
      },
      network: {
        ...prof.network,
        proxy_url: strOrNull('proxy_url'),
        proxy_bypass: csv('proxy_bypass'),
        use_local_proxy: form.querySelector('[name="use_local_proxy"]').checked,
        seclusion_offline: form.querySelector('[name="seclusion_offline"]').checked,
        block_webrtc_leak: form.querySelector('[name="block_webrtc_leak"]').checked,
        host_overrides: parseHostOverridesLines(fd.get('host_overrides')),
        blocked_hosts: lines('blocked_hosts'),
        latency_ms: Math.max(0, Number(fd.get('latency_ms')) || 0),
        blocked_resource_types: [...form.querySelectorAll('input[name="blocked_resource_types"]:checked')].map((el) => el.value),
        block_private_networks: form.querySelector('[name="block_private_networks"]').checked,
        blocked_cidrs: String(fd.get('blocked_cidrs') || '').split(/[\s,]+/).map((s) => s.trim()).filter(Boolean),
        easylist_enabled: form.querySelector('[name="easylist_enabled"]').checked,
        easylist_rules: lines('easylist_rules'),
        host_rate_limit_ms: Math.max(0, Math.trunc(Number(fd.get('host_rate_limit_ms')) || 0)),
        host_rate_limit_burst: Math.max(0, Math.min(64, Math.trunc(Number(fd.get('host_rate_limit_burst')) || 0))),
        rewrite_rules: rewriteRules,
      },
      identity: {
        ...prof.identity,
        user_agent: strOrNull('user_agent'),
        sync_client_hints: form.querySelector('[name="sync_client_hints"]').checked,
        is_mobile: form.querySelector('[name="is_mobile"]').checked,
        platform: strOrNull('platform'),
        timezone: strOrNull('timezone'),
        locale: strOrNull('locale'),
        accept_language: strOrNull('accept_language'),
        viewport_width: numOrNull('viewport_width'),
        viewport_height: numOrNull('viewport_height'),
        device_scale_factor: numOrNull('device_scale_factor'),
        screen_width: numOrNull('screen_width'),
        screen_height: numOrNull('screen_height'),
        color_depth: numOrNull('color_depth'),
        hardware_concurrency: numOrNull('hardware_concurrency'),
        device_memory_gb: numOrNull('device_memory_gb'),
        webgl_vendor: strOrNull('webgl_vendor'),
        webgl_renderer: strOrNull('webgl_renderer'),
        font_allowlist: lines('font_allowlist'),
        canvas_noise_seed: numOrNull('canvas_noise_seed'),
        audio_noise_seed: numOrNull('audio_noise_seed'),
        client_rects_noise_seed: numOrNull('client_rects_noise_seed'),
        hide_webdriver: form.querySelector('[name="hide_webdriver"]').checked,
        block_battery_api: form.querySelector('[name="block_battery_api"]').checked,
        block_webrtc_js: form.querySelector('[name="block_webrtc_js"]').checked,
        sanitize_media_devices: form.querySelector('[name="sanitize_media_devices"]').checked,
        deterministic_freeze: form.querySelector('[name="deterministic_freeze"]').checked,
        freeze_epoch_ms: numOrNull('freeze_epoch_ms') != null ? Math.trunc(numOrNull('freeze_epoch_ms')) : null,
        freeze_seed: numOrNull('freeze_seed') != null ? Math.max(0, Math.trunc(numOrNull('freeze_seed'))) : null,
        freeze_css_animations: form.querySelector('[name="freeze_css_animations"]').checked,
        geolocation,
        extra_headers: parseHeadersLines(fd.get('extra_headers')),
      },
      extensions: {
        ...prof.extensions,
        extension_dirs: lines('extension_dirs'),
        preload_scripts: scripts,
        inpage_devtools: form.querySelector('[name="inpage_devtools"]').checked,
      },
      window: {
        ...prof.window,
        mode: String(fd.get('window_mode') || 'normal'),
        width: Number(fd.get('window_width')) || 1280,
        height: Number(fd.get('window_height')) || 800,
        possession_tier: String(fd.get('possession_tier') || 'tier3_baseline'),
        max_memory_mb: (() => {
          const mb = numOrNull('max_memory_mb');
          return mb != null ? Math.max(256, Math.round(mb)) : null;
        })(),
        muted: form.querySelector('[name="muted"]').checked,
        gpu_accelerated: form.querySelector('[name="gpu_accelerated"]').checked,
        wasm_optimized: form.querySelector('[name="wasm_optimized"]').checked,
      },
      access: {
        ...prof.access,
        enable_cdp: form.querySelector('[name="enable_cdp"]').checked,
        cdp_port: Number(fd.get('cdp_port')) || 0,
        allow_mcp: form.querySelector('[name="allow_mcp"]').checked,
        cdp_gateway_enabled: form.querySelector('[name="cdp_gateway_enabled"]').checked,
        idle_timeout_secs: Math.max(0, Math.trunc(Number(fd.get('idle_timeout_secs')) || 0)),
      },
    };
    if (!updated.id) delete updated.id;

    try {
      const saved = await pumenCall('avatar.upsert', { profile: updated });
      showToast(t('avatars.savedToast', { name: saved.name }), 'success');
      dlg.close();
      ctx.refresh();
    } catch (err) {
      showToast(err.message, 'error');
    }
  });
}

/* ───────────────────────── Live State Inspector Drawer ───────────────────────── */

function openAvatarInspector(ctx, avatar, runtimeState, allAvatars, runningIds = new Set()) {
  let running = Boolean(runtimeState && runtimeState.running);
  let suspended = Boolean(runtimeState && runtimeState.suspended);
  let currentAvatar = structuredClone(avatar);
  const tabs = [
    { id: 'tabs', label: t('inspector.tab.tabs') },
    { id: 'cookies', label: t('inspector.tab.cookies') },
    { id: 'bookmarks', label: t('inspector.tab.bookmarks') },
    { id: 'history', label: t('inspector.tab.history') },
    { id: 'extensions', label: t('inspector.tab.extensions') },
    { id: 'storage', label: t('inspector.tab.storage') },
    { id: 'prefs', label: t('inspector.tab.prefs') },
    { id: 'swap', label: t('inspector.tab.swap') },
    { id: 'fajuan', label: t('inspector.tab.fajuan') },
    { id: 'snapshots', label: t('inspector.tab.snapshots') },
  ];

  const dlg = openOverlay({
    title: t('inspector.title', { name: avatar.name }),
    subtitle: running
      ? `PID ${runtimeState.pid || '—'} · CDP :${runtimeState.cdp_port || '—'}${suspended ? ` · ${t('common.suspended')}` : ''}`
      : t('common.stopped'),
    variant: 'drawer',
    closeLabel: t('common.close'),
    bodyHtml: `
      ${!running ? `<div class="avk-callout avk-status-card" data-tone="warn">${msym('info')}<span>${escHtml(t('inspector.notRunningHint'))}</span></div>` : ''}
      <div class="avk-tabs" role="tablist">
        ${tabs.map((tb, i) => `
          <button type="button" role="tab" class="avk-tab ${i === 0 ? 'active' : ''}" aria-selected="${i === 0}" data-ins-tab="${tb.id}">${escHtml(tb.label)}</button>
        `).join('')}
      </div>
      <div id="insContent" class="avk-inspector-content"></div>
    `,
  });

  const content = dlg.body.querySelector('#insContent');
  let activeTab = 'tabs';
  let historyQuery = '';
  let historyLimit = 100;

  async function renderTab(tabId) {
    activeTab = tabId;
    dlg.body.querySelectorAll('[data-ins-tab]').forEach((b) => {
      b.classList.toggle('active', b.dataset.insTab === tabId);
      b.setAttribute('aria-selected', String(b.dataset.insTab === tabId));
    });

    if (tabId === 'tabs') {
      const list = running ? await pumenCall('tab.list', { id: avatar.id }).catch(() => []) : [];
      content.innerHTML = `
        <div class="avk-inline-form">
          <input type="url" id="insNewTabUrl" placeholder="https://example.org/" value="https://example.org/" ${running ? '' : 'disabled'} />
          <button type="button" class="avk-btn avk-btn-filled" id="insOpenTabBtn" ${running ? '' : 'disabled'}>${msym('add')}<span>${escHtml(t('inspector.openUrl'))}</span></button>
        </div>
        <div class="avk-stack-sm">
          ${list.length ? list.map((tb) => `
            <div class="avk-subcard">
              <div class="avk-subcard-row">
                <strong class="avk-truncate">${escHtml(tb.title || tb.url)}</strong>
                <div class="avk-head-actions">
                  <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" data-activate-tab="${escHtml(tb.id)}">${msym('open_in_full')}<span>${escHtml(t('inspector.activateTab'))}</span></button>
                  <button type="button" class="avk-btn avk-btn-text avk-btn-danger-text avk-btn-sm" data-close-tab="${escHtml(tb.id)}">${msym('close')}<span>${escHtml(t('inspector.closeTab'))}</span></button>
                </div>
              </div>
              <div class="avk-inline-form">
                <input type="text" class="avk-mono" data-nav-url="${escHtml(tb.id)}" value="${escHtml(tb.url)}" />
                <button type="button" class="avk-btn avk-btn-tonal" data-nav-go="${escHtml(tb.id)}">${escHtml(t('inspector.navigate'))}</button>
              </div>
            </div>
          `).join('') : `<p class="avk-muted">${escHtml(t('common.noData'))}</p>`}
        </div>
      `;
      content.querySelector('#insOpenTabBtn')?.addEventListener('click', async () => {
        const url = content.querySelector('#insNewTabUrl').value.trim();
        if (!url) return;
        try {
          await pumenCall('tab.open', { id: avatar.id, url });
          renderTab('tabs');
        } catch (err) { showToast(err.message, 'error'); }
      });
      content.querySelectorAll('[data-activate-tab]').forEach((b) => {
        b.addEventListener('click', async () => {
          try {
            await pumenCall('tab.activate', { avatar_id: avatar.id, id: avatar.id, tab_id: b.dataset.activateTab });
            showToast(t('inspector.tabActivatedToast'), 'success');
            renderTab('tabs');
          } catch (err) { showToast(err.message, 'error'); }
        });
      });
      content.querySelectorAll('[data-close-tab]').forEach((b) => {
        b.addEventListener('click', async () => {
          await pumenCall('tab.close', { id: avatar.id, tab_id: b.dataset.closeTab }).catch((e) => showToast(e.message, 'error'));
          renderTab('tabs');
        });
      });
      content.querySelectorAll('[data-nav-go]').forEach((b) => {
        b.addEventListener('click', async () => {
          const tabIdAttr = b.dataset.navGo;
          const url = content.querySelector(`[data-nav-url="${CSS.escape(tabIdAttr)}"]`).value.trim();
          await pumenCall('tab.navigate', { id: avatar.id, tab_id: tabIdAttr, url }).catch((e) => showToast(e.message, 'error'));
          showToast(t('common.apply'), 'success');
          renderTab('tabs');
        });
      });
      return;
    }

    if (tabId === 'cookies') {
      const cookies = running ? await pumenCall('cookie.list', { id: avatar.id }).catch(() => []) : [];
      content.innerHTML = `
        <div class="avk-subcard">
          <div class="avk-form-grid-3">
            <input type="text" id="ckName" placeholder="${escHtml(t('inspector.cookieName'))}" ${running ? '' : 'disabled'} />
            <input type="text" id="ckVal" placeholder="${escHtml(t('inspector.cookieValue'))}" ${running ? '' : 'disabled'} />
            <input type="text" id="ckDomain" placeholder="${escHtml(t('inspector.cookieDomain'))} (example.org)" ${running ? '' : 'disabled'} />
          </div>
          <div class="avk-card-actions">
            <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="ckInjectBtn" ${running ? '' : 'disabled'}>${msym('add')}<span>${escHtml(t('inspector.cookieInject'))}</span></button>
          </div>
        </div>

        <div class="avk-subcard">
          <div class="avk-panel-head">
            <span class="avk-field-label">${escHtml(t('inspector.cookieNetscapeTitle'))}</span>
            <div class="avk-head-actions">
              <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="ckExportNsBtn" ${running ? '' : 'disabled'}>${msym('download')}<span>${escHtml(t('inspector.cookieExportNetscape'))}</span></button>
              <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="ckImportNsBtn" ${running ? '' : 'disabled'}>${msym('upload')}<span>${escHtml(t('inspector.cookieImportNetscape'))}</span></button>
              <button type="button" class="avk-btn avk-btn-text avk-btn-sm" id="ckCopyNsBtn">${msym('content_copy')}<span>${escHtml(t('common.copy'))}</span></button>
            </div>
          </div>
          <textarea id="ckNetscapeText" rows="3" class="avk-mono" placeholder="${escHtml(t('inspector.cookieNetscapePlaceholder'))}" ${running ? '' : 'disabled'}></textarea>
        </div>

        <div class="avk-table-wrap">
          <table class="avk-table">
            <thead><tr><th>${escHtml(t('inspector.cookieName'))}</th><th>${escHtml(t('inspector.cookieValue'))}</th><th>${escHtml(t('inspector.cookieDomain'))}</th><th></th></tr></thead>
            <tbody>
              ${cookies.length ? cookies.map((c) => `
                <tr>
                  <td class="avk-mono">${escHtml(c.name)}</td>
                  <td class="avk-mono avk-truncate-cell">${escHtml(c.value)}</td>
                  <td class="avk-mono">${escHtml(c.domain)}</td>
                  <td><button type="button" class="avk-btn avk-btn-text avk-btn-danger-text avk-btn-sm" data-del-ck="${escHtml(c.name)}" data-del-dom="${escHtml(c.domain || '')}">${escHtml(t('inspector.cookieDelete'))}</button></td>
                </tr>
              `).join('') : `<tr><td colspan="4" class="avk-muted">${escHtml(t('common.noData'))}</td></tr>`}
            </tbody>
          </table>
        </div>
      `;
      content.querySelector('#ckInjectBtn')?.addEventListener('click', async () => {
        const name = content.querySelector('#ckName').value.trim();
        const value = content.querySelector('#ckVal').value;
        const domain = content.querySelector('#ckDomain').value.trim();
        if (!name || !domain) return showToast('Name & Domain required', 'warn');
        try {
          await pumenCall('cookie.set', { id: avatar.id, cookie: { name, value, domain, path: '/' } });
          showToast(t('inspector.cookieInject'), 'success');
          renderTab('cookies');
        } catch (err) { showToast(err.message, 'error'); }
      });
      content.querySelector('#ckExportNsBtn')?.addEventListener('click', async () => {
        try {
          const res = await pumenCall('cookie.export_netscape', { id: avatar.id });
          const text = typeof res === 'string' ? res : (res?.text || res?.netscape || '');
          content.querySelector('#ckNetscapeText').value = text;
          showToast(`${t('inspector.cookieExportNetscape')} (${res?.count ?? cookies.length})`, 'success');
        } catch (err) { showToast(err.message, 'error'); }
      });
      content.querySelector('#ckImportNsBtn')?.addEventListener('click', async () => {
        const text = content.querySelector('#ckNetscapeText').value.trim();
        if (!text) return showToast(t('inspector.cookieNetscapePlaceholder'), 'warn');
        try {
          const res = await pumenCall('cookie.import_netscape', { id: avatar.id, text });
          showToast(`${t('inspector.cookieImportNetscape')}: ${res?.injected ?? res?.parsed ?? 0}`, 'success');
          renderTab('cookies');
        } catch (err) { showToast(err.message, 'error'); }
      });
      content.querySelector('#ckCopyNsBtn')?.addEventListener('click', () => {
        const val = content.querySelector('#ckNetscapeText').value;
        if (val) copyText(val, t('common.copied'));
      });
      content.querySelectorAll('[data-del-ck]').forEach((b) => {
        b.addEventListener('click', async () => {
          await pumenCall('cookie.delete', { id: avatar.id, name: b.dataset.delCk, domain: b.dataset.delDom || undefined }).catch((e) => showToast(e.message, 'error'));
          renderTab('cookies');
        });
      });
      return;
    }

    if (tabId === 'bookmarks') {
      const rawBm = await pumenCall('bookmark.list', { id: avatar.id }).catch(() => []);
      const bookmarks = Array.isArray(rawBm) ? rawBm : (rawBm?.bookmarks || rawBm?.items || []);
      content.innerHTML = `
        <div class="avk-subcard">
          <div class="avk-form-grid-2">
            <input type="text" id="bmFolder" value="bookmark_bar" placeholder="${escHtml(t('inspector.bookmarkFolder'))}" />
            <input type="text" id="bmName" placeholder="${escHtml(t('inspector.bookmarkName'))}" />
            <input type="url" class="avk-mono avk-span-full" id="bmUrl" placeholder="${escHtml(t('inspector.bookmarkUrl'))}" />
          </div>
          <div class="avk-card-actions">
            <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="bmAddBtn">${msym('add')}<span>${escHtml(t('inspector.bookmarkAdd'))}</span></button>
          </div>
        </div>

        <div class="avk-subcard">
          <div class="avk-inline-form">
            <input type="text" class="avk-mono" id="bmMergeDir" placeholder="${escHtml(t('inspector.bookmarkMergeDir'))}" />
            <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="bmMergeBtn">${msym('sync_alt')}<span>${escHtml(t('inspector.bookmarkMergeBtn'))}</span></button>
          </div>
          <div class="avk-card-actions">
            <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="bmExportHtmlBtn">${msym('download')}<span>${escHtml(t('inspector.bookmarkExportHtml'))}</span></button>
            <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="bmImportHtmlBtn">${msym('upload')}<span>${escHtml(t('inspector.bookmarkImportHtml'))}</span></button>
            <button type="button" class="avk-btn avk-btn-text avk-btn-sm" id="bmCopyHtmlBtn">${msym('content_copy')}<span>${escHtml(t('common.copy'))}</span></button>
          </div>
          <textarea id="bmHtmlBox" rows="3" class="avk-mono" placeholder="${escHtml(t('inspector.bookmarkHtmlPlaceholder'))}"></textarea>
        </div>

        <div class="avk-compact-list">
          ${bookmarks.length ? bookmarks.map((bm) => `
            <div class="avk-compact-item">
              <div class="avk-compact-item-head">
                <span class="avk-compact-item-title">${escHtml(bm.name || bm.url)}</span>
                <span class="avk-chip avk-chip-subtle">${escHtml(bm.folder || 'bookmark_bar')}</span>
                <button type="button" class="avk-btn avk-btn-text avk-btn-danger-text avk-btn-sm" data-del-bm="${escHtml(bm.url)}">${msym('delete')}</button>
              </div>
              <div class="avk-url-line">${escHtml(bm.url)}</div>
            </div>
          `).join('') : `<p class="avk-muted">${escHtml(t('common.noData'))}</p>`}
        </div>
      `;
      content.querySelector('#bmAddBtn')?.addEventListener('click', async () => {
        const folder = content.querySelector('#bmFolder').value.trim() || 'bookmark_bar';
        const name = content.querySelector('#bmName').value.trim();
        const url = content.querySelector('#bmUrl').value.trim();
        if (!url) return showToast(t('inspector.bookmarkUrl'), 'warn');
        try {
          await pumenCall('bookmark.add', { id: avatar.id, folder, name: name || url, url });
          showToast(t('inspector.bookmarkAdd'), 'success');
          renderTab('bookmarks');
        } catch (err) { showToast(err.message, 'error'); }
      });
      content.querySelector('#bmMergeBtn')?.addEventListener('click', async () => {
        const source_dir = content.querySelector('#bmMergeDir').value.trim();
        if (!source_dir) return showToast(t('inspector.bookmarkMergeDir'), 'warn');
        try {
          const res = await pumenCall('bookmark.merge', { id: avatar.id, source_dir });
          showToast(`+${res?.added ?? 0} / skipped ${res?.skipped ?? 0}`, 'success');
          renderTab('bookmarks');
        } catch (err) { showToast(err.message, 'error'); }
      });
      content.querySelector('#bmExportHtmlBtn')?.addEventListener('click', async () => {
        try {
          const res = await pumenCall('bookmark.export_html', { id: avatar.id });
          const html = typeof res === 'string' ? res : (res?.html || '');
          content.querySelector('#bmHtmlBox').value = html;
          showToast(t('inspector.bookmarkExportHtml'), 'success');
        } catch (err) { showToast(err.message, 'error'); }
      });
      content.querySelector('#bmImportHtmlBtn')?.addEventListener('click', async () => {
        const html = content.querySelector('#bmHtmlBox').value.trim();
        if (!html) return showToast(t('inspector.bookmarkHtmlPlaceholder'), 'warn');
        try {
          const res = await pumenCall('bookmark.import_html', { id: avatar.id, html });
          showToast(`${t('inspector.bookmarkImportHtml')}: +${res?.added ?? res?.imported ?? 0}`, 'success');
          renderTab('bookmarks');
        } catch (err) { showToast(err.message, 'error'); }
      });
      content.querySelector('#bmCopyHtmlBtn')?.addEventListener('click', () => {
        const val = content.querySelector('#bmHtmlBox').value;
        if (val) copyText(val, t('common.copied'));
      });
      content.querySelectorAll('[data-del-bm]').forEach((b) => {
        b.addEventListener('click', async () => {
          await pumenCall('bookmark.delete', { id: avatar.id, url: b.dataset.delBm }).catch((e) => showToast(e.message, 'error'));
          renderTab('bookmarks');
        });
      });
      return;
    }

    if (tabId === 'history') {
      const hRes = await pumenCall('history.list', {
        id: avatar.id,
        query: historyQuery || undefined,
        limit: historyLimit,
      }).catch(() => ({ entries: [], top_domains: [], total_urls_scanned: 0 }));
      const entries = hRes?.entries || (Array.isArray(hRes) ? hRes : []);
      const topDomains = hRes?.top_domains || [];
      const scanned = hRes?.total_urls_scanned ?? entries.length;

      content.innerHTML = `
        <div class="avk-inline-form">
          <input type="text" id="histQueryInput" value="${escHtml(historyQuery)}" placeholder="${escHtml(t('inspector.historySearchPlaceholder'))}" />
          <select id="histLimitSel" aria-label="Limit">
            ${[50, 100, 200].map((n) => `<option value="${n}" ${historyLimit === n ? 'selected' : ''}>${n}</option>`).join('')}
          </select>
          <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="histSearchBtn">${msym('search')}<span>${escHtml(t('common.search'))}</span></button>
        </div>
        <p class="avk-muted">${escHtml(t('inspector.historyScanned', { count: scanned }))}</p>
        ${topDomains.length ? `
          <div class="avk-stack-sm">
            <span class="avk-field-label">${escHtml(t('inspector.historyTopDomains'))}</span>
            <div class="avk-domain-strip">
              ${topDomains.slice(0, 10).map((d) => `
                <button type="button" class="avk-domain-pill" data-hist-dom="${escHtml(d.domain)}">
                  <span>${escHtml(d.domain)}</span>
                  <strong>${d.total_visits}</strong>
                </button>
              `).join('')}
            </div>
          </div>
        ` : ''}
        <div class="avk-compact-list">
          ${entries.length ? entries.map((h) => `
            <div class="avk-compact-item">
              <div class="avk-compact-item-head">
                <span class="avk-compact-item-title">${escHtml(h.title || h.url)}</span>
                <span class="avk-chip avk-chip-subtle">${escHtml(t('inspector.historyVisits', { count: h.visit_count || 1 }))}</span>
                <span class="avk-muted">${escHtml(shortTime(h.last_visit_time))}</span>
              </div>
              <div class="avk-url-line">${escHtml(h.url)}</div>
            </div>
          `).join('') : `<p class="avk-muted">${escHtml(t('common.noData'))}</p>`}
        </div>
      `;
      const runHistorySearch = () => {
        historyQuery = content.querySelector('#histQueryInput').value.trim();
        historyLimit = Number(content.querySelector('#histLimitSel').value) || 100;
        renderTab('history');
      };
      content.querySelector('#histSearchBtn')?.addEventListener('click', runHistorySearch);
      content.querySelector('#histQueryInput')?.addEventListener('keydown', (ev) => {
        if (ev.key === 'Enter') { ev.preventDefault(); runHistorySearch(); }
      });
      content.querySelectorAll('[data-hist-dom]').forEach((btn) => {
        btn.addEventListener('click', () => {
          historyQuery = btn.dataset.histDom;
          renderTab('history');
        });
      });
      return;
    }

    if (tabId === 'extensions') {
      const [rawExts, freshAv] = await Promise.all([
        pumenCall('extension.list', { id: avatar.id }).catch(() => []),
        pumenCall('avatar.get', { id: avatar.id }).catch(() => currentAvatar),
      ]);
      if (freshAv && freshAv.id) currentAvatar = freshAv;
      const exts = Array.isArray(rawExts) ? rawExts : (rawExts?.extensions || []);
      const mountedDirs = new Set(currentAvatar.extensions?.extension_dirs || []);

      const renderExtCard = (ext, allowRemove = false) => `
        <div class="avk-subcard avk-status-card" data-tone="${ext.valid ? 'success' : 'warn'}">
          <div class="avk-compact-item-head">
            <span class="avk-compact-item-title">${msym('extension')} ${escHtml(ext.name || ext.dir)}</span>
            <div class="avk-badge-strip">
              ${ext.version ? `<span class="avk-mono-badge">v${escHtml(ext.version)}</span>` : ''}
              ${ext.manifest_version ? `<span class="avk-chip avk-chip-primary">MV${ext.manifest_version}</span>` : ''}
              <span class="avk-chip ${ext.valid ? 'avk-chip-success' : 'avk-chip-warn'}">${ext.valid ? `✓ ${escHtml(t('inspector.extValid'))}` : `× ${escHtml(t('inspector.extInvalid'))}`}</span>
              ${allowRemove ? `<button type="button" class="avk-btn avk-btn-text avk-btn-danger-text avk-btn-sm" data-ext-remove-dir="${escHtml(ext.dir)}">${msym('delete')}<span>${escHtml(t('inspector.extRemoveDirBtn'))}</span></button>` : ''}
            </div>
          </div>
          ${ext.description ? `<p class="avk-muted">${escHtml(ext.description)}</p>` : ''}
          ${ext.error ? `<p class="avk-warn-text">${escHtml(ext.error)}</p>` : ''}
          ${(ext.permissions || []).length ? `
            <div class="avk-badge-strip">
              <span class="avk-field-label">${escHtml(t('inspector.extPermissions'))}:</span>
              ${ext.permissions.slice(0, 6).map((pm) => `<span class="avk-tag-pill">${escHtml(pm)}</span>`).join('')}
              ${ext.permissions.length > 6 ? `<span class="avk-tag-pill">+${ext.permissions.length - 6}</span>` : ''}
            </div>
          ` : ''}
          <div class="avk-url-line">${escHtml(ext.dir)}</div>
        </div>
      `;

      content.innerHTML = `
        <div class="avk-subcard">
          <span class="avk-field-label">${escHtml(t('inspector.extArchiveTitle'))}</span>
          <div class="avk-inline-form">
            <input type="text" class="avk-mono" id="extArchiveInput" placeholder="${escHtml(t('inspector.extArchivePlaceholder'))}" />
            <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="extInstallArchiveBtn">${msym('upload')}<span>${escHtml(t('inspector.extArchiveInstallBtn'))}</span></button>
          </div>
        </div>

        <div class="avk-subcard">
          <span class="avk-field-label">${escHtml(t('inspector.extAddDirTitle'))}</span>
          <div class="avk-inline-form">
            <input type="text" class="avk-mono" id="extAddDirInput" placeholder="${escHtml(t('inspector.extAddDirPlaceholder'))}" />
            <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="extAddDirBtn">${msym('add')}<span>${escHtml(t('inspector.extAddDirBtn'))}</span></button>
          </div>
        </div>

        <div class="avk-subcard">
          <div class="avk-inline-form">
            <input type="text" class="avk-mono" id="extInspectDirInput" placeholder="${escHtml(t('inspector.extInspectDir'))}" />
            <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="extInspectDirBtn">${msym('search')}<span>${escHtml(t('inspector.extInspectBtn'))}</span></button>
          </div>
          <div id="extInspectDirOut"></div>
        </div>

        <div class="avk-stack-sm">
          ${exts.length ? exts.map((ext) => renderExtCard(ext, mountedDirs.has(ext.dir))).join('') : `<p class="avk-muted">${escHtml(t('common.noData'))}</p>`}
        </div>
      `;

      content.querySelector('#extInstallArchiveBtn')?.addEventListener('click', async () => {
        const archive_path = content.querySelector('#extArchiveInput').value.trim();
        if (!archive_path) return showToast(t('inspector.extArchivePlaceholder'), 'warn');
        try {
          const res = await pumenCall('extension.install_archive', { avatar_id: avatar.id, archive_path });
          showToast(t('inspector.extArchiveInstalledToast', { name: res?.extension?.name || archive_path }), 'success');
          renderTab('extensions');
          ctx.refresh();
        } catch (err) { showToast(err.message, 'error'); }
      });

      content.querySelector('#extAddDirBtn')?.addEventListener('click', async () => {
        const dir = content.querySelector('#extAddDirInput').value.trim();
        if (!dir) return showToast(t('inspector.extAddDirPlaceholder'), 'warn');
        try {
          const next = structuredClone(currentAvatar);
          if (!next.extensions) next.extensions = { extension_dirs: [], preload_scripts: [] };
          if (!Array.isArray(next.extensions.extension_dirs)) next.extensions.extension_dirs = [];
          if (!next.extensions.extension_dirs.includes(dir)) {
            next.extensions.extension_dirs.push(dir);
          }
          currentAvatar = await pumenCall('avatar.upsert', { profile: next });
          showToast(t('inspector.extAddDirBtn'), 'success');
          renderTab('extensions');
          ctx.refresh();
        } catch (err) { showToast(err.message, 'error'); }
      });

      content.querySelectorAll('[data-ext-remove-dir]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const targetDir = btn.dataset.extRemoveDir;
          try {
            const next = structuredClone(currentAvatar);
            if (!next.extensions) next.extensions = { extension_dirs: [], preload_scripts: [] };
            next.extensions.extension_dirs = (next.extensions.extension_dirs || []).filter((d) => d !== targetDir);
            currentAvatar = await pumenCall('avatar.upsert', { profile: next });
            showToast(t('inspector.extRemoveDirBtn'), 'success');
            renderTab('extensions');
            ctx.refresh();
          } catch (err) { showToast(err.message, 'error'); }
        });
      });

      content.querySelector('#extInspectDirBtn')?.addEventListener('click', async () => {
        const dir = content.querySelector('#extInspectDirInput').value.trim();
        if (!dir) return showToast(t('inspector.extInspectDir'), 'warn');
        try {
          const info = await pumenCall('extension.inspect_dir', { dir });
          content.querySelector('#extInspectDirOut').innerHTML = renderExtCard(info, false);
        } catch (err) { showToast(err.message, 'error'); }
      });
      return;
    }

    if (tabId === 'storage') {
      const [st, caches, idbs] = running
        ? await Promise.all([
            pumenCall('storage.get', { id: avatar.id }).catch(() => ({ origin: '', local_storage: {}, session_storage: {} })),
            pumenCall('storage.cache_list', { avatar_id: avatar.id }).catch(() => []),
            pumenCall('storage.indexeddb_list', { avatar_id: avatar.id }).catch(() => []),
          ])
        : [{ origin: '', local_storage: {}, session_storage: {} }, [], []];
      const localEntries = Object.entries(st.local_storage || {});
      const sessEntries = Object.entries(st.session_storage || {});
      const cacheList = Array.isArray(caches) ? caches : [];
      const idbList = Array.isArray(idbs) ? idbs : [];

      content.innerHTML = `
        <div class="avk-panel-head">
          <span class="avk-mono">Origin: ${escHtml(st.origin || '—')}</span>
          <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="insClearCacheBtn" ${running ? '' : 'disabled'}>${msym('delete_sweep')}<span>${escHtml(t('inspector.clearCache'))}</span></button>
        </div>

        <!-- Selective Clear Browsing Data -->
        <div class="avk-subcard">
          <span class="avk-field-label">${escHtml(t('inspector.clearDataTitle'))}</span>
          <div class="avk-check-grid">
            <label class="avk-inline-check"><input type="checkbox" id="cbClearCookies" ${running ? '' : 'disabled'} /><span>${escHtml(t('inspector.clearCookies'))}</span></label>
            <label class="avk-inline-check"><input type="checkbox" id="cbClearCache" checked ${running ? '' : 'disabled'} /><span>${escHtml(t('inspector.clearCacheOpt'))}</span></label>
            <label class="avk-inline-check"><input type="checkbox" id="cbClearStorage" ${running ? '' : 'disabled'} /><span>${escHtml(t('inspector.clearStorageOpt'))}</span></label>
          </div>
          <div class="avk-inline-form">
            <input type="text" class="avk-mono" id="cbClearOrigin" value="${escHtml(st.origin || '')}" placeholder="${escHtml(t('inspector.clearOriginPlaceholder'))}" ${running ? '' : 'disabled'} />
            <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="insClearBrowsingBtn" ${running ? '' : 'disabled'}>${msym('delete_sweep')}<span>${escHtml(t('inspector.clearDataRunBtn'))}</span></button>
          </div>
        </div>

        <!-- Live CacheStorage Replacement -->
        <div class="avk-subcard">
          <h4 class="avk-subhead">${msym('layers')}<span>${escHtml(t('inspector.cacheStorageTitle'))} (${cacheList.length})</span></h4>
          <div class="avk-form-grid-2">
            <input type="text" class="avk-mono" id="csCacheName" value="${escHtml(cacheList[0]?.cache_name || 'avk-static-v1')}" placeholder="${escHtml(t('inspector.cacheName'))}" ${running ? '' : 'disabled'} />
            <input type="url" class="avk-mono" id="csUrl" value="${escHtml((st.origin || 'https://example.org') + '/avk-override.json')}" placeholder="${escHtml(t('inspector.cacheUrl'))}" ${running ? '' : 'disabled'} />
            <input type="number" id="csStatus" min="200" max="599" value="200" placeholder="${escHtml(t('inspector.cacheStatus'))}" ${running ? '' : 'disabled'} />
            <input type="text" class="avk-mono" id="csContentType" value="application/json; charset=utf-8" placeholder="${escHtml(t('inspector.cacheContentType'))}" ${running ? '' : 'disabled'} />
            <textarea id="csBody" rows="2" class="avk-mono avk-span-full" placeholder="${escHtml(t('inspector.cacheBody'))}" ${running ? '' : 'disabled'}>{"avalokite_cached": true}</textarea>
          </div>
          <div class="avk-card-actions">
            <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="csPutBtn" ${running ? '' : 'disabled'}>${msym('save')}<span>${escHtml(t('inspector.cachePutBtn'))}</span></button>
          </div>
          <div class="avk-stack-sm" id="csListHost">
            ${cacheList.length ? cacheList.map((bucket) => `
              <div class="avk-compact-item">
                <div class="avk-compact-item-head">
                  <strong class="avk-mono">${escHtml(bucket.cache_name)}</strong>
                  <span class="avk-chip avk-chip-subtle">${escHtml(bucket.security_origin || '')} · ${bucket.entry_count ?? (bucket.entries || []).length}</span>
                </div>
                <div class="avk-stack-sm">
                  ${(bucket.entries || []).length ? bucket.entries.map((ent) => `
                    <div class="avk-cache-entry-row">
                      <span class="avk-cache-entry-url" title="${escHtml(ent.url)}">${escHtml(ent.url)}</span>
                      <span class="avk-mono-badge">${ent.status || 200}</span>
                      ${ent.content_type ? `<span class="avk-chip avk-chip-subtle">${escHtml(ent.content_type.split(';')[0])}</span>` : ''}
                      <button type="button" class="avk-btn avk-btn-text avk-btn-danger-text avk-btn-sm" data-cs-del-name="${escHtml(bucket.cache_name)}" data-cs-del-url="${escHtml(ent.url)}">${msym('delete')}</button>
                    </div>
                  `).join('') : `<span class="avk-muted">${escHtml(t('common.noData'))}</span>`}
                </div>
              </div>
            `).join('') : `<p class="avk-muted">${escHtml(t('common.noData'))}</p>`}
          </div>
        </div>

        <!-- IndexedDB Databases -->
        <div class="avk-subcard">
          <h4 class="avk-subhead">${msym('data_object')}<span>${escHtml(t('inspector.idbTitle'))} (${idbList.length})</span></h4>
          <div class="avk-compact-list">
            ${idbList.length ? idbList.map((db) => `
              <div class="avk-compact-item">
                <div class="avk-compact-item-head">
                  <strong class="avk-mono">${escHtml(db.name)}</strong>
                  <span class="avk-chip avk-chip-primary">v${db.version ?? 1}</span>
                </div>
                <div class="avk-url-line">${escHtml(db.security_origin || '')}</div>
                <div class="avk-badge-strip">
                  ${(db.object_stores || []).length
                    ? db.object_stores.map((os) => `<span class="avk-mono-badge">${escHtml(os.name)}${os.key_path ? ` (${escHtml(typeof os.key_path === 'string' ? os.key_path : JSON.stringify(os.key_path))})` : ''}</span>`).join('')
                    : `<span class="avk-muted">${escHtml(t('common.noData'))}</span>`}
                </div>
              </div>
            `).join('') : `<p class="avk-muted">${escHtml(t('common.noData'))}</p>`}
          </div>
        </div>

        <!-- localStorage & sessionStorage -->
        <div class="avk-subcard">
          <div class="avk-form-grid-3">
            <select id="stKind" ${running ? '' : 'disabled'}>
              <option value="local">localStorage</option>
              <option value="session">sessionStorage</option>
            </select>
            <input type="text" id="stKey" placeholder="${escHtml(t('inspector.storageKey'))}" ${running ? '' : 'disabled'} />
            <input type="text" id="stVal" placeholder="${escHtml(t('inspector.storageVal'))}" ${running ? '' : 'disabled'} />
          </div>
          <div class="avk-card-actions">
            <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="stSetBtn" ${running ? '' : 'disabled'}>${escHtml(t('inspector.storageSet'))}</button>
          </div>
        </div>
        <h4 class="avk-subhead">localStorage (${localEntries.length})</h4>
        <pre class="avk-code-box">${escHtml(JSON.stringify(st.local_storage || {}, null, 2))}</pre>
        <h4 class="avk-subhead">sessionStorage (${sessEntries.length})</h4>
        <pre class="avk-code-box">${escHtml(JSON.stringify(st.session_storage || {}, null, 2))}</pre>
      `;

      content.querySelector('#insClearCacheBtn')?.addEventListener('click', async () => {
        try {
          await pumenCall('cache.clear', { id: avatar.id });
          showToast(t('inspector.clearCache'), 'success');
        } catch (err) { showToast(err.message, 'error'); }
      });

      content.querySelector('#insClearBrowsingBtn')?.addEventListener('click', async () => {
        const clear_cookies = Boolean(content.querySelector('#cbClearCookies')?.checked);
        const clear_cache = Boolean(content.querySelector('#cbClearCache')?.checked);
        const clear_storage = Boolean(content.querySelector('#cbClearStorage')?.checked);
        const origin = content.querySelector('#cbClearOrigin')?.value.trim() || undefined;
        if (!clear_cookies && !clear_cache && !clear_storage) return showToast(t('inspector.clearDataTitle'), 'warn');
        try {
          await pumenCall('storage.clear_browsing_data', {
            avatar_id: avatar.id,
            clear_cookies,
            clear_cache,
            clear_storage,
            origin,
          });
          showToast(t('inspector.clearDataDoneToast'), 'success');
          renderTab('storage');
        } catch (err) { showToast(err.message, 'error'); }
      });

      content.querySelector('#csPutBtn')?.addEventListener('click', async () => {
        const cache_name = content.querySelector('#csCacheName').value.trim();
        const url = content.querySelector('#csUrl').value.trim();
        const status = Number(content.querySelector('#csStatus').value) || 200;
        const content_type = content.querySelector('#csContentType').value.trim() || 'text/plain; charset=utf-8';
        const body = content.querySelector('#csBody').value;
        if (!cache_name || !url) return showToast('cache_name & url required', 'warn');
        try {
          const res = await pumenCall('storage.cache_put', {
            avatar_id: avatar.id,
            cache_name,
            url,
            status,
            content_type,
            body,
          });
          showToast(t('inspector.cachePutToast', { bytes: res?.body_bytes ?? body.length }), 'success');
          renderTab('storage');
        } catch (err) { showToast(err.message, 'error'); }
      });

      content.querySelectorAll('[data-cs-del-url]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          try {
            await pumenCall('storage.cache_delete', {
              avatar_id: avatar.id,
              cache_name: btn.dataset.csDelName,
              url: btn.dataset.csDelUrl,
            });
            showToast(t('inspector.cacheDelToast'), 'success');
            renderTab('storage');
          } catch (err) { showToast(err.message, 'error'); }
        });
      });

      content.querySelector('#stSetBtn')?.addEventListener('click', async () => {
        const kind = content.querySelector('#stKind').value;
        const key = content.querySelector('#stKey').value.trim();
        const value = content.querySelector('#stVal').value;
        if (!key) return;
        try {
          await pumenCall('storage.set', { id: avatar.id, kind, key, value });
          showToast(t('inspector.storageSet'), 'success');
          renderTab('storage');
        } catch (err) { showToast(err.message, 'error'); }
      });
      return;
    }

    if (tabId === 'prefs') {
      const prefs = await pumenCall('prefs.get', { avatar_id: avatar.id }).catch(() => ({
        exists: false,
        prefs_path: '',
        homepage: null,
        download_dir: null,
        spellcheck_enabled: null,
        do_not_track: null,
        accept_languages: null,
        autofill_enabled: null,
        password_manager_enabled: null,
        translate_enabled: null,
        custom_paths: {},
      }));

      content.innerHTML = `
        <div class="avk-subcard avk-status-card" data-tone="${prefs.exists ? 'success' : 'neutral'}">
          <div class="avk-panel-head">
            <h4 class="avk-subhead" style="margin:0">${msym('tune')}<span>${escHtml(t('inspector.prefsTitle'))}</span></h4>
            <span class="avk-chip ${prefs.exists ? 'avk-chip-success' : 'avk-chip-neutral'}">● ${escHtml(prefs.exists ? t('inspector.prefsExists') : t('inspector.prefsMissing'))}</span>
          </div>
          <p class="avk-muted">${escHtml(t('inspector.prefsDesc'))}</p>
          ${prefs.prefs_path ? `<div class="avk-url-line">${escHtml(prefs.prefs_path)}</div>` : ''}
        </div>

        <div class="avk-subcard">
          <div class="avk-form-grid-2">
            <label class="avk-field avk-span-full">
              <span>${escHtml(t('inspector.prefsHomepage'))}</span>
              <input type="text" class="avk-mono" id="prefsHomepage" value="${escHtml(prefs.homepage || '')}" placeholder="https://example.org/" />
            </label>
            <label class="avk-field avk-span-full">
              <span>${escHtml(t('inspector.prefsDownloadDir'))}</span>
              <div class="avk-inline-form">
                <input type="text" class="avk-mono" id="prefsDownloadDir" value="${escHtml(prefs.download_dir || currentAvatar.home?.downloads_dir || '')}" placeholder="C:\\Avalokite\\downloads" />
                ${running ? `<button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="prefsSyncDlLiveBtn">${msym('download')}<span>${escHtml(t('inspector.prefsSyncDownloadLive'))}</span></button>` : ''}
              </div>
            </label>
            <label class="avk-field avk-span-full">
              <span>${escHtml(t('inspector.prefsAcceptLang'))}</span>
              <input type="text" class="avk-mono" id="prefsAcceptLang" value="${escHtml(prefs.accept_languages || '')}" placeholder="zh-CN,zh,en-US,en" />
            </label>
          </div>
          <div class="avk-switch-grid">
            <label class="avk-toggle-row"><input type="checkbox" id="prefsSpellcheck" ${prefs.spellcheck_enabled ? 'checked' : ''} /><span>${escHtml(t('inspector.prefsSpellcheck'))}</span></label>
            <label class="avk-toggle-row"><input type="checkbox" id="prefsDnt" ${prefs.do_not_track ? 'checked' : ''} /><span>${escHtml(t('inspector.prefsDnt'))}</span></label>
            <label class="avk-toggle-row"><input type="checkbox" id="prefsAutofill" ${prefs.autofill_enabled ? 'checked' : ''} /><span>${escHtml(t('inspector.prefsAutofill'))}</span></label>
            <label class="avk-toggle-row"><input type="checkbox" id="prefsPwdMgr" ${prefs.password_manager_enabled ? 'checked' : ''} /><span>${escHtml(t('inspector.prefsPasswordMgr'))}</span></label>
            <label class="avk-toggle-row"><input type="checkbox" id="prefsTranslate" ${prefs.translate_enabled ? 'checked' : ''} /><span>${escHtml(t('inspector.prefsTranslate'))}</span></label>
          </div>
          <label class="avk-field">
            <span>${escHtml(t('inspector.prefsCustomJson'))}</span>
            <textarea id="prefsCustomJson" rows="3" class="avk-mono" placeholder='{"browser.show_home_button": true}'>${escHtml(Object.keys(prefs.custom_paths || {}).length ? JSON.stringify(prefs.custom_paths, null, 2) : '')}</textarea>
          </label>
          <div class="avk-card-actions">
            <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="prefsSaveBtn">${msym('save')}<span>${escHtml(t('inspector.prefsSaveBtn'))}</span></button>
          </div>
        </div>

        <div class="avk-subcard">
          <div class="avk-inline-form">
            <input type="text" class="avk-mono" id="prefsDotPathInput" placeholder="${escHtml(t('inspector.prefsDotPathQuery'))}" />
            <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="prefsQueryBtn">${msym('search')}<span>${escHtml(t('inspector.prefsQueryBtn'))}</span></button>
          </div>
          <pre class="avk-code-box" id="prefsQueryOut" hidden></pre>
        </div>
      `;

      content.querySelector('#prefsSyncDlLiveBtn')?.addEventListener('click', async () => {
        const download_path = content.querySelector('#prefsDownloadDir').value.trim();
        if (!download_path) return showToast(t('inspector.prefsDownloadDir'), 'warn');
        try {
          await pumenCall('page.set_download_dir', { avatar_id: avatar.id, download_path });
          showToast(t('inspector.prefsSyncDownloadLive'), 'success');
        } catch (err) { showToast(err.message, 'error'); }
      });

      content.querySelector('#prefsSaveBtn')?.addEventListener('click', async () => {
        const customRaw = content.querySelector('#prefsCustomJson').value.trim();
        let custom_paths = {};
        if (customRaw) {
          try {
            const parsed = JSON.parse(customRaw);
            if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
              throw new Error('Custom JSON patch must be an object');
            }
            custom_paths = parsed;
          } catch (err) {
            return showToast(err.message, 'error');
          }
        }
        const hp = content.querySelector('#prefsHomepage').value.trim();
        const dl = content.querySelector('#prefsDownloadDir').value.trim();
        const lang = content.querySelector('#prefsAcceptLang').value.trim();
        const patch = {
          ...(hp ? { homepage: hp } : {}),
          ...(dl ? { download_dir: dl } : {}),
          ...(lang ? { accept_languages: lang } : {}),
          spellcheck_enabled: content.querySelector('#prefsSpellcheck').checked,
          do_not_track: content.querySelector('#prefsDnt').checked,
          autofill_enabled: content.querySelector('#prefsAutofill').checked,
          password_manager_enabled: content.querySelector('#prefsPwdMgr').checked,
          translate_enabled: content.querySelector('#prefsTranslate').checked,
          custom_paths,
        };
        try {
          await pumenCall('prefs.set', { avatar_id: avatar.id, patch });
          showToast(t('inspector.prefsSavedToast'), 'success');
          renderTab('prefs');
        } catch (err) { showToast(err.message, 'error'); }
      });

      content.querySelector('#prefsQueryBtn')?.addEventListener('click', async () => {
        const dot_path = content.querySelector('#prefsDotPathInput').value.trim();
        if (!dot_path) return;
        const out = content.querySelector('#prefsQueryOut');
        try {
          const res = await pumenCall('prefs.get', { avatar_id: avatar.id, dot_path });
          out.textContent = JSON.stringify(res, null, 2);
          out.hidden = false;
        } catch (err) {
          out.textContent = `Error: ${err.message}`;
          out.hidden = false;
        }
      });
      return;
    }

    if (tabId === 'swap') {
      const others = allAvatars.filter((a) => a.id !== avatar.id);
      const compKinds = ['kernel', 'network', 'identity', 'extensions', 'window', 'access', 'cookies', 'bookmarks', 'storage'];
      content.innerHTML = `
        <div class="avk-subcard">
          <p class="avk-muted">${escHtml(t('inspector.swapDesc'))}</p>
          <label class="avk-field">
            <span>${escHtml(t('inspector.swapSource'))}</span>
            <select id="swapSourceSelect">
              ${others.map((o) => `<option value="${escHtml(o.id)}">${escHtml(o.name)} (${escHtml(o.dojo)})</option>`).join('')}
            </select>
          </label>
          <div class="avk-check-grid">
            ${compKinds.map((c) => `
              <label class="avk-inline-check"><input type="checkbox" name="swap_comp" value="${c}" ${c === 'identity' || c === 'network' ? 'checked' : ''} /><span>${c}</span></label>
            `).join('')}
          </div>
          <div class="avk-card-actions">
            <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="swapRunBtn" ${others.length ? '' : 'disabled'}>${msym('swap_horiz')}<span>${escHtml(t('inspector.swapRun'))}</span></button>
          </div>
        </div>
        <div id="insDeconstructHost"></div>
      `;
      content.querySelector('#swapRunBtn')?.addEventListener('click', async () => {
        const sourceId = content.querySelector('#swapSourceSelect').value;
        const comps = [...content.querySelectorAll('input[name="swap_comp"]:checked')].map((el) => el.value);
        if (!sourceId || !comps.length) return showToast('Select source and components', 'warn');
        try {
          await pumenCall('avatar.swap_components', { target_id: avatar.id, source_id: sourceId, components: comps });
          showToast(`${t('inspector.swapRun')}: ${comps.join(', ')}`, 'success');
          ctx.refresh();
        } catch (err) { showToast(err.message, 'error'); }
      });
      mountDeconstructTransplantCard(content.querySelector('#insDeconstructHost'), {
        avatars: allAvatars,
        runningIds,
        fixedTargetAvatarId: avatar.id,
        compact: true,
        onTransplanted: () => ctx.refresh(),
      });
      return;
    }

    if (tabId === 'fajuan') {
      content.innerHTML = `
        <div class="avk-subcard">
          <h4>${escHtml(t('inspector.fajuanExportTitle'))}</h4>
          <label class="avk-field">
            <span>${escHtml(t('inspector.fajuanOutPath'))}</span>
            <input type="text" class="avk-mono" id="fjOutPath" value="C:\\Users\\Public\\${escHtml(avatar.id)}.avpack" />
          </label>
          <label class="avk-field">
            <span>${escHtml(t('inspector.fajuanPassword'))}</span>
            <input type="password" id="fjOutPass" placeholder="Optional AES-256-GCM passphrase" />
          </label>
          <label class="avk-toggle-row">
            <input type="checkbox" id="fjIncludeFiles" checked />
            <span>${escHtml(t('inspector.fajuanIncludeFiles'))}</span>
          </label>
          <button type="button" class="avk-btn avk-btn-filled" id="fjExportBtn">${msym('download')}<span>${escHtml(t('inspector.fajuanExportBtn'))}</span></button>
        </div>

        <div class="avk-subcard">
          <h4>${escHtml(t('inspector.fajuanImportTitle'))}</h4>
          <label class="avk-field">
            <span>${escHtml(t('inspector.fajuanPackPath'))}</span>
            <input type="text" class="avk-mono" id="fjInPath" placeholder="C:\\path\\to\\avatar.avpack" />
          </label>
          <label class="avk-field">
            <span>${escHtml(t('inspector.fajuanPassword'))}</span>
            <input type="password" id="fjInPass" />
          </label>
          <button type="button" class="avk-btn avk-btn-tonal" id="fjImportIntoBtn">${msym('upload')}<span>${escHtml(t('inspector.fajuanImportBtn'))}</span></button>
        </div>
      `;
      content.querySelector('#fjExportBtn')?.addEventListener('click', async () => {
        const out_path = content.querySelector('#fjOutPath').value.trim();
        const password = content.querySelector('#fjOutPass').value || undefined;
        const include_home_files = content.querySelector('#fjIncludeFiles').checked;
        if (!out_path) return;
        try {
          const mf = await pumenCall('pack.export', { id: avatar.id, out_path, include_home_files, password });
          showToast(`Fajuan exported (${mf.encrypted ? 'AES-256-GCM' : 'Plain'})`, 'success');
        } catch (err) { showToast(err.message, 'error'); }
      });
      content.querySelector('#fjImportIntoBtn')?.addEventListener('click', async () => {
        const pack_path = content.querySelector('#fjInPath').value.trim();
        const password = content.querySelector('#fjInPass').value || undefined;
        if (!pack_path) return;
        try {
          await pumenCall('pack.import', { pack_path, password, into_avatar_id: avatar.id });
          showToast('Fajuan imported', 'success');
          ctx.refresh();
        } catch (err) { showToast(err.message, 'error'); }
      });
      return;
    }

    if (tabId === 'snapshots') {
      const snaps = await pumenCall('snapshot.list', { avatar_id: avatar.id }).catch(() => []);
      content.innerHTML = `
        <div class="avk-subcard">
          <h4>${escHtml(t('inspector.snapFreezeTitle'))}</h4>
          <div class="avk-form-grid-2">
            <input type="text" id="snapName" value="快照 ${new Date().toTimeString().slice(0, 5)}" placeholder="${escHtml(t('inspector.snapName'))}" />
            <input type="text" id="snapNotes" placeholder="${escHtml(t('inspector.snapNotes'))}" />
          </div>
          <label class="avk-toggle-row">
            <input type="checkbox" id="snapIncFiles" checked />
            <span>${escHtml(t('inspector.snapIncludeFiles'))}</span>
          </label>
          <div class="avk-card-actions">
            <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="snapFreezeBtn">${msym('layers')}<span>${escHtml(t('inspector.snapFreezeBtn'))}</span></button>
            <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="snapHotFreezeBtn" ${running ? '' : 'disabled'}>${msym('pause')}<span>${escHtml(t('inspector.snapHotFreezeBtn'))}</span></button>
            <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="snapHotThawBtn">${msym('play_arrow')}<span>${escHtml(t('inspector.snapHotThawBtn'))}</span></button>
          </div>
        </div>

        <div class="avk-subcard">
          <h4>${msym('sync_alt')} ${escHtml(t('inspector.snapDiffTitle'))}</h4>
          ${snaps.length >= 2 ? `
            <div class="avk-form-grid-2">
              <label class="avk-field">
                <span>${escHtml(t('inspector.snapDiffA'))}</span>
                <select id="snapDiffA">
                  ${snaps.map((sn, i) => `<option value="${escHtml(sn.id)}" ${i === 1 ? 'selected' : ''}>${escHtml(sn.name)}</option>`).join('')}
                </select>
              </label>
              <label class="avk-field">
                <span>${escHtml(t('inspector.snapDiffB'))}</span>
                <select id="snapDiffB">
                  ${snaps.map((sn, i) => `<option value="${escHtml(sn.id)}" ${i === 0 ? 'selected' : ''}>${escHtml(sn.name)}</option>`).join('')}
                </select>
              </label>
            </div>
            <div class="avk-card-actions">
              <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="snapDiffBtn">${msym('sync_alt')}<span>${escHtml(t('inspector.snapDiffRun'))}</span></button>
            </div>
            <div id="snapDiffOut" class="avk-diff-group"></div>
          ` : `<p class="avk-muted">${escHtml(t('inspector.snapDiffNeedTwo'))}</p>`}
        </div>

        <div class="avk-stack-sm">
          ${snaps.length ? snaps.map((sn) => `
            <div class="avk-subcard avk-status-card" data-tone="primary">
              <div class="avk-subcard-row">
                <strong>${escHtml(sn.name)}</strong>
                <span class="avk-muted">${escHtml(shortTime(sn.created_at))}</span>
              </div>
              <div class="avk-badge-strip">
                <span class="avk-mono-badge">Tabs: ${sn.tab_count}</span>
                <span class="avk-mono-badge">Cookies: ${sn.cookie_count}</span>
                <span class="avk-mono-badge">Origins: ${sn.storage_origins}</span>
              </div>
              <div class="avk-card-actions">
                <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" data-snap-restore="${escHtml(sn.id)}">${msym('restart_alt')}<span>${escHtml(t('inspector.snapRestoreBtn'))}</span></button>
                <button type="button" class="avk-btn avk-btn-text avk-btn-danger-text avk-btn-sm" data-snap-del="${escHtml(sn.id)}">${msym('delete')}</button>
              </div>
            </div>
          `).join('') : `<p class="avk-muted">${escHtml(t('common.noData'))}</p>`}
        </div>
      `;
      content.querySelector('#snapFreezeBtn')?.addEventListener('click', async () => {
        const name = content.querySelector('#snapName').value.trim() || 'Quick Freeze';
        const notes = content.querySelector('#snapNotes').value.trim();
        const include_files = content.querySelector('#snapIncFiles').checked;
        try {
          await pumenCall('snapshot.freeze', { id: avatar.id, name, include_files, notes });
          showToast(t('inspector.snapFreezeBtn'), 'success');
          renderTab('snapshots');
        } catch (err) { showToast(err.message, 'error'); }
      });
      content.querySelector('#snapHotFreezeBtn')?.addEventListener('click', async () => {
        const name = content.querySelector('#snapName').value.trim() || 'Hot Freeze';
        const include_files = content.querySelector('#snapIncFiles').checked;
        try {
          await pumenCall('snapshot.hot_freeze', { id: avatar.id, name, include_files });
          suspended = true;
          showToast(t('inspector.snapHotFreezeBtn'), 'success');
          renderTab('snapshots');
          ctx.refresh();
        } catch (err) { showToast(err.message, 'error'); }
      });
      content.querySelector('#snapHotThawBtn')?.addEventListener('click', async () => {
        const latestId = snaps[0]?.id || undefined;
        try {
          await pumenCall('snapshot.hot_thaw', { id: avatar.id, snapshot_id: suspended ? undefined : latestId });
          running = true;
          suspended = false;
          showToast(t('inspector.snapHotThawBtn'), 'success');
          renderTab('snapshots');
          ctx.refresh();
        } catch (err) { showToast(err.message, 'error'); }
      });
      content.querySelector('#snapDiffBtn')?.addEventListener('click', async () => {
        const snapshot_a = content.querySelector('#snapDiffA').value;
        const snapshot_b = content.querySelector('#snapDiffB').value;
        const out = content.querySelector('#snapDiffOut');
        try {
          const d = await pumenCall('snapshot.diff', { snapshot_a, snapshot_b });
          const totalChanges =
            (d.tabs_added?.length || 0) +
            (d.tabs_removed?.length || 0) +
            (d.cookies_added?.length || 0) +
            (d.cookies_modified?.length || 0) +
            (d.cookies_removed?.length || 0) +
            (d.storage_origins_added?.length || 0) +
            (d.storage_origins_removed?.length || 0);
          if (!totalChanges) {
            out.innerHTML = `<p class="avk-muted">${escHtml(t('inspector.snapDiffEmpty'))}</p>`;
            return;
          }
          const rows = [
            ...(d.tabs_added || []).map((tb) => `<div class="avk-diff-row"><span class="avk-chip avk-chip-success">+Tab</span><span>${escHtml(tb.url)}</span></div>`),
            ...(d.tabs_removed || []).map((tb) => `<div class="avk-diff-row"><span class="avk-chip avk-chip-error">-Tab</span><span>${escHtml(tb.url)}</span></div>`),
            ...(d.cookies_added || []).map((c) => `<div class="avk-diff-row"><span class="avk-chip avk-chip-success">+Cookie</span><span>${escHtml(c.domain)} ${escHtml(c.name)}=${escHtml(c.new_value || '')}</span></div>`),
            ...(d.cookies_modified || []).map((c) => `<div class="avk-diff-row"><span class="avk-chip avk-chip-warn">~Cookie</span><span>${escHtml(c.domain)} ${escHtml(c.name)}: ${escHtml(c.old_value || '')} -> ${escHtml(c.new_value || '')}</span></div>`),
            ...(d.cookies_removed || []).map((c) => `<div class="avk-diff-row"><span class="avk-chip avk-chip-error">-Cookie</span><span>${escHtml(c.domain)} ${escHtml(c.name)}</span></div>`),
            ...(d.storage_origins_added || []).map((o) => `<div class="avk-diff-row"><span class="avk-chip avk-chip-success">+Origin</span><span>${escHtml(o)}</span></div>`),
            ...(d.storage_origins_removed || []).map((o) => `<div class="avk-diff-row"><span class="avk-chip avk-chip-error">-Origin</span><span>${escHtml(o)}</span></div>`),
          ];
          out.innerHTML = `
            <div class="avk-badge-strip">
              <span class="avk-chip avk-chip-success">${escHtml(t('inspector.snapDiffTabsAdded'))}: ${d.tabs_added?.length || 0}</span>
              <span class="avk-chip avk-chip-error">${escHtml(t('inspector.snapDiffTabsRemoved'))}: ${d.tabs_removed?.length || 0}</span>
              <span class="avk-chip avk-chip-success">${escHtml(t('inspector.snapDiffCookiesAdded'))}: ${d.cookies_added?.length || 0}</span>
              <span class="avk-chip avk-chip-warn">${escHtml(t('inspector.snapDiffCookiesModified'))}: ${d.cookies_modified?.length || 0}</span>
              <span class="avk-chip avk-chip-error">${escHtml(t('inspector.snapDiffCookiesRemoved'))}: ${d.cookies_removed?.length || 0}</span>
            </div>
            ${rows.join('')}
          `;
        } catch (err) { showToast(err.message, 'error'); }
      });
      content.querySelectorAll('[data-snap-restore]').forEach((b) => {
        b.addEventListener('click', async () => {
          try {
            await pumenCall('snapshot.restore', { snapshot_id: b.dataset.snapRestore });
            showToast(t('inspector.snapRestoreBtn'), 'success');
            ctx.refresh();
          } catch (err) { showToast(err.message, 'error'); }
        });
      });
      content.querySelectorAll('[data-snap-del]').forEach((b) => {
        b.addEventListener('click', async () => {
          await pumenCall('snapshot.delete', { snapshot_id: b.dataset.snapDel }).catch((e) => showToast(e.message, 'error'));
          renderTab('snapshots');
        });
      });
    }
  }

  dlg.body.querySelectorAll('[data-ins-tab]').forEach((btn) => {
    btn.addEventListener('click', () => renderTab(btn.dataset.insTab));
  });
  renderTab(activeTab);
}

/* ───────────────────────── Batch Clone, Batch Create & Quick Fajuan Import Modals ───────────────────────── */

function openBatchCloneModal(ctx, selectedAvatars) {
  const first = selectedAvatars[0];
  const dlg = openOverlay({
    title: t('avatars.batchCloneTitle'),
    variant: 'modal',
    closeLabel: t('common.close'),
    bodyHtml: `
      <div class="avk-form-grid-2">
        <label class="avk-field avk-span-full">
          <span>${escHtml(t('avatars.batchCloneSource'))}</span>
          <select id="bclSource">
            ${selectedAvatars.map((a) => `<option value="${escHtml(a.id)}">${escHtml(a.name)}</option>`).join('')}
          </select>
        </label>
        <label class="avk-field">
          <span>${escHtml(t('avatars.batchCloneCount'))}</span>
          <input type="number" id="bclCount" min="1" max="20" value="3" />
        </label>
        <label class="avk-field">
          <span>${escHtml(t('avatars.batchClonePrefix'))}</span>
          <input type="text" id="bclPrefix" value="${escHtml(`${first?.name || 'Avatar'} - 副本`)}" />
        </label>
        <label class="avk-toggle-row avk-span-full">
          <input type="checkbox" id="bclCopyData" checked />
          <span>${escHtml(t('avatars.batchCloneCopyData'))}</span>
        </label>
      </div>
    `,
    footerHtml: `
      <button type="button" class="avk-btn avk-btn-text" data-bcl-cancel>${escHtml(t('common.cancel'))}</button>
      <button type="button" class="avk-btn avk-btn-filled" data-bcl-run>${msym('content_copy')}<span>${escHtml(t('avatars.batchCloneRun'))}</span></button>
    `,
  });
  dlg.footer.querySelector('[data-bcl-cancel]')?.addEventListener('click', () => dlg.close());
  dlg.footer.querySelector('[data-bcl-run]')?.addEventListener('click', async () => {
    const source_avatar_id = dlg.body.querySelector('#bclSource').value;
    const count = Math.max(1, Math.min(20, Number(dlg.body.querySelector('#bclCount').value) || 2));
    const name_prefix = dlg.body.querySelector('#bclPrefix').value.trim() || undefined;
    const copy_data = dlg.body.querySelector('#bclCopyData').checked;
    try {
      const created = await pumenCall('avatar.batch_clone', {
        source_avatar_id,
        count,
        name_prefix,
        copy_data,
      });
      showToast(`${t('avatars.batchClone')}: ${Array.isArray(created) ? created.length : count}`, 'success');
      dlg.close();
      ctx.refresh();
    } catch (err) { showToast(err.message, 'error'); }
  });
}

function openBatchCreateModal(ctx) {
  const dlg = openOverlay({
    title: t('batch.title'),
    variant: 'modal',
    closeLabel: t('common.close'),
    bodyHtml: `
      <div class="avk-form-grid-2">
        <label class="avk-field"><span>${escHtml(t('batch.prefix'))}</span><input type="text" id="bcPrefix" value="Worker" /></label>
        <label class="avk-field"><span>${escHtml(t('batch.count'))}</span><input type="number" id="bcCount" min="1" max="100" value="3" /></label>
        <label class="avk-field">
          <span>${escHtml(t('batch.preset'))}</span>
          <select id="bcPreset">
            <option value="bare_chromium">bare_chromium</option>
            <option value="agent_headed">agent_headed</option>
            <option value="headless">headless</option>
            <option value="game_wasm">game_wasm</option>
          </select>
        </label>
        <label class="avk-field"><span>${escHtml(t('batch.dojo'))}</span><input type="text" id="bcDojo" value="批量道场" /></label>
      </div>
    `,
    footerHtml: `
      <button type="button" class="avk-btn avk-btn-text" data-bc-cancel>${escHtml(t('common.cancel'))}</button>
      <button type="button" class="avk-btn avk-btn-filled" data-bc-run>${msym('add')}<span>${escHtml(t('common.create'))}</span></button>
    `,
  });
  dlg.footer.querySelector('[data-bc-cancel]')?.addEventListener('click', () => dlg.close());
  dlg.footer.querySelector('[data-bc-run]')?.addEventListener('click', async () => {
    try {
      const created = await pumenCall('avatar.batch_create', {
        prefix: dlg.body.querySelector('#bcPrefix').value.trim() || 'Avatar',
        count: Number(dlg.body.querySelector('#bcCount').value) || 2,
        preset: dlg.body.querySelector('#bcPreset').value,
        dojo: dlg.body.querySelector('#bcDojo').value.trim() || undefined,
      });
      showToast(`${t('batch.title')}: ${created.length}`, 'success');
      dlg.close();
      ctx.refresh();
    } catch (err) { showToast(err.message, 'error'); }
  });
}

function openQuickImportPackModal(ctx) {
  const dlg = openOverlay({
    title: t('avatars.importFajuan'),
    variant: 'modal',
    closeLabel: t('common.close'),
    bodyHtml: `
      <div class="avk-stack-sm">
        <label class="avk-field"><span>${escHtml(t('inspector.fajuanPackPath'))}</span><input type="text" class="avk-mono" id="qiPath" placeholder="C:\\path\\to\\avatar.avpack" /></label>
        <label class="avk-field"><span>${escHtml(t('inspector.fajuanPassword'))}</span><input type="password" id="qiPass" /></label>
      </div>
    `,
    footerHtml: `
      <button type="button" class="avk-btn avk-btn-text" data-qi-cancel>${escHtml(t('common.cancel'))}</button>
      <button type="button" class="avk-btn avk-btn-filled" data-qi-run>${msym('upload')}<span>${escHtml(t('common.import'))}</span></button>
    `,
  });
  dlg.footer.querySelector('[data-qi-cancel]')?.addEventListener('click', () => dlg.close());
  dlg.footer.querySelector('[data-qi-run]')?.addEventListener('click', async () => {
    const pack_path = dlg.body.querySelector('#qiPath').value.trim();
    if (!pack_path) return;
    try {
      await pumenCall('pack.import', { pack_path, password: dlg.body.querySelector('#qiPass').value || undefined });
      showToast(t('avatars.importFajuan'), 'success');
      dlg.close();
      ctx.refresh();
    } catch (err) { showToast(err.message, 'error'); }
  });
}
