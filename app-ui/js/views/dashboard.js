/*
 * views/dashboard.js - View 1: 菩提概览 (Bodhi Overview / Dashboard)
 */
import { pumenCall, getBridgeMode } from '../bridge.js';
import { t, getLocale } from '../i18n.js';
import { msym } from '../icons.js';
import { escHtml, shortTime, showToast } from '../ui-helpers.js';

const PRESET_ICONS = {
  headless: 'terminal',
  agent_headed: 'smart_toy',
  bare_chromium: 'bolt',
  game_wasm: 'rocket_launch',
};

export async function renderDashboard(container, ctx) {
  container.innerHTML = `<div class="avk-loading">${escHtml(t('common.loading'))}</div>`;

  const [listData, kernels, presets, snapshots, journal, ping] = await Promise.all([
    pumenCall('avatar.list').catch(() => ({ avatars: [], states: [] })),
    pumenCall('kernel.list').catch(() => []),
    pumenCall('preset.list').catch(() => []),
    pumenCall('snapshot.list').catch(() => []),
    pumenCall('journal.list', { limit: 8 }).catch(() => []),
    pumenCall('ping').catch(() => ({ version: '0.0.2' })),
  ]);

  const avatars = listData.avatars || [];
  const states = listData.states || [];
  const runningCount = states.filter((s) => s.running).length;
  const isEn = getLocale() === 'en';
  const mode = getBridgeMode();

  const presetCards = presets.map((pr) => {
    const pName = t(`dash.preset.${pr.kind}.name`) !== `dash.preset.${pr.kind}.name`
      ? t(`dash.preset.${pr.kind}.name`)
      : (isEn ? pr.name_en : pr.name_zh);
    const pDesc = t(`dash.preset.${pr.kind}.desc`) !== `dash.preset.${pr.kind}.desc`
      ? t(`dash.preset.${pr.kind}.desc`)
      : (isEn ? pr.summary_en : pr.summary_zh);
    const ico = PRESET_ICONS[pr.kind] || 'apps';
    return `
      <article class="avk-card avk-preset-card" data-preset="${escHtml(pr.kind)}">
        <div class="avk-card-head">
          <div class="avk-icon-badge">${msym(ico)}</div>
          <div class="avk-card-titles">
            <h3 class="avk-card-title">${escHtml(pName)}</h3>
            <span class="avk-chip avk-chip-subtle">${escHtml(pr.target_use || pr.id)}</span>
          </div>
        </div>
        <p class="avk-card-desc">${escHtml(pDesc)}</p>
        <div class="avk-card-actions">
          <button type="button" class="avk-btn avk-btn-filled" data-preset-launch="${escHtml(pr.kind)}">
            ${msym('play_arrow')}<span>${escHtml(t('dash.presetLaunch'))}</span>
          </button>
          <button type="button" class="avk-btn avk-btn-tonal" data-preset-create="${escHtml(pr.kind)}">
            ${msym('add')}<span>${escHtml(t('dash.presetCreateOnly'))}</span>
          </button>
        </div>
      </article>
    `;
  }).join('');

  const journalRows = journal.length
    ? journal.map((j) => `
        <li class="avk-journal-item">
          <span class="avk-chip avk-chip-event">${escHtml(j.event)}</span>
          <span class="avk-journal-summary">${escHtml(j.summary)}</span>
          <span class="avk-journal-time">${escHtml(shortTime(j.timestamp))}</span>
        </li>
      `).join('')
    : `<li class="avk-empty-inline">${escHtml(t('common.noData'))}</li>`;

  container.innerHTML = `
    <div class="avk-view avk-view-dashboard">
      <header class="avk-page-head">
        <div>
          <h1 class="avk-page-title">${msym('grid_view')}<span>${escHtml(t('dash.title'))}</span></h1>
          <p class="avk-page-sub">${escHtml(t('dash.subtitle'))}</p>
        </div>
        <div class="avk-head-actions">
          <button type="button" class="avk-btn avk-btn-tonal" id="dashOpenAvatars">
            ${msym('devices')}<span>${escHtml(t('dash.openAvatars'))}</span>
          </button>
          ${runningCount > 0 ? `
            <button type="button" class="avk-btn avk-btn-outlined" id="dashStopAll">
              ${msym('stop')}<span>${escHtml(t('dash.stopAll'))} (${runningCount})</span>
            </button>
          ` : ''}
        </div>
      </header>

      <section class="avk-metrics-grid" aria-label="Metrics">
        <div class="avk-metric-card avk-status-card" data-tone="primary">
          <div class="avk-metric-label">${msym('devices')}<span>${escHtml(t('dash.statTotalAvatars'))}</span></div>
          <div class="avk-metric-value">${avatars.length}</div>
        </div>
        <div class="avk-metric-card avk-status-card" data-tone="${runningCount > 0 ? 'success' : 'neutral'}">
          <div class="avk-metric-label">${msym('play_arrow')}<span>${escHtml(t('dash.statRunning'))}</span></div>
          <div class="avk-metric-value">${runningCount}</div>
        </div>
        <div class="avk-metric-card avk-status-card" data-tone="primary">
          <div class="avk-metric-label">${msym('memory')}<span>${escHtml(t('dash.statKernels'))}</span></div>
          <div class="avk-metric-value">${kernels.length}</div>
        </div>
        <div class="avk-metric-card avk-status-card" data-tone="neutral">
          <div class="avk-metric-label">${msym('layers')}<span>${escHtml(t('dash.statSnapshots'))}</span></div>
          <div class="avk-metric-value">${snapshots.length}</div>
        </div>
      </section>

      <section class="avk-section">
        <div class="avk-section-head">
          <div>
            <h2 class="avk-section-title">${msym('auto_awesome')}<span>${escHtml(t('dash.presetsTitle'))}</span></h2>
            <p class="avk-section-desc">${escHtml(t('dash.presetsDesc'))}</p>
          </div>
        </div>
        <div class="avk-preset-grid">${presetCards}</div>
      </section>

      <section class="avk-banner avk-status-card" data-tone="primary">
        <div class="avk-banner-body">
          <h2 class="avk-banner-title">${msym('travel_explore')}<span>${escHtml(t('dash.takeoverBannerTitle'))}</span></h2>
          <p class="avk-banner-desc">${escHtml(t('dash.takeoverBannerDesc'))}</p>
        </div>
        <button type="button" class="avk-btn avk-btn-filled" id="dashTakeoverCta">
          ${msym('swap_horiz')}<span>${escHtml(t('dash.takeoverCta'))}</span>
        </button>
      </section>

      <section class="avk-split-grid">
        <div class="avk-panel">
          <div class="avk-panel-head">
            <h2 class="avk-panel-title">${msym('history')}<span>${escHtml(t('dash.recentJournal'))}</span></h2>
            <button type="button" class="avk-btn avk-btn-text" id="dashViewJournal">${escHtml(t('dash.viewAllJournal'))}</button>
          </div>
          <ul class="avk-journal-list">${journalRows}</ul>
        </div>
        <div class="avk-panel">
          <div class="avk-panel-head">
            <h2 class="avk-panel-title">${msym('dns')}<span>${escHtml(t('dash.runtimeHealth'))}</span></h2>
            <span class="avk-chip ${mode === 'preview' ? 'avk-chip-warn' : 'avk-chip-success'}">● ${escHtml(mode === 'tauri' ? t('topbar.modeTauri') : mode === 'http' ? t('topbar.modeHttp') : t('topbar.modePreview'))}</span>
          </div>
          <dl class="avk-kv-list">
            <dt>App / Version</dt><dd>${escHtml(ping.app || 'Avalokite')} ${escHtml(ping.version || '0.0.2')}</dd>
            <dt>Data Root</dt><dd class="avk-mono">${escHtml(ping.data_root || '—')}</dd>
            <dt>Kernels Dir</dt><dd class="avk-mono">${escHtml(ping.kernels_dir || '—')}</dd>
            <dt>Tier 2 Hook DLL</dt><dd>${ping.hook_dll_available ? escHtml(t('common.supported')) : escHtml(t('common.none'))}</dd>
          </dl>
        </div>
      </section>
    </div>
  `;

  container.querySelector('#dashOpenAvatars')?.addEventListener('click', () => ctx.navigate('avatars'));
  container.querySelector('#dashTakeoverCta')?.addEventListener('click', () => ctx.navigate('kernels'));
  container.querySelector('#dashViewJournal')?.addEventListener('click', () => ctx.navigate('schedule'));

  container.querySelector('#dashStopAll')?.addEventListener('click', async () => {
    try {
      const res = await pumenCall('avatar.stop_all');
      showToast(`${t('dash.stopAll')}: ${res.stopped_count ?? 0}`, 'success');
      ctx.refresh();
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  const handlePreset = async (kind, alsoLaunch) => {
    const label = t(`dash.preset.${kind}.name`) !== `dash.preset.${kind}.name`
      ? t(`dash.preset.${kind}.name`)
      : kind;
    const suffix = String(Date.now()).slice(-3);
    try {
      const created = await pumenCall('preset.create', { name: `${label} #${suffix}`, preset: kind });
      if (alsoLaunch) {
        await pumenCall('avatar.launch', { id: created.id });
        showToast(t('avatars.launchedToast', { name: created.name }), 'success');
      } else {
        showToast(t('avatars.savedToast', { name: created.name }), 'success');
      }
      ctx.refresh();
    } catch (err) {
      showToast(err.message, 'error');
    }
  };

  container.querySelectorAll('[data-preset-launch]').forEach((btn) => {
    btn.addEventListener('click', () => handlePreset(btn.dataset.presetLaunch, true));
  });
  container.querySelectorAll('[data-preset-create]').forEach((btn) => {
    btn.addEventListener('click', () => handlePreset(btn.dataset.presetCreate, false));
  });
}
