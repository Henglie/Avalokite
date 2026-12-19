/*
 * views/settings.js - View 7: 设置与关于 (Settings & About)
 * M3 Dynamic Color (Yangliu-Qing #5A7052 default + 7 presets + custom hex picker),
 * Appearance (System/Light/Dark), Motion (Normal/Reduced),
 * 8-Language switcher with honest translation coverage reporting,
 * Version 0.0.2, Apache-2.0, "基于 Material 3 的自实现", and Honest Technical Ceiling disclosure.
 */
import {
  AVK_ACCENT_PRESETS,
  DEFAULT_SEED,
  getThemeState,
  setAppearance,
  setAccentSeed,
  resetAccentToDefault,
  setMotionPreference,
} from '../theme.js';
import {
  t,
  getLocale,
  setLocale,
  LOCALE_META,
  getTranslationCoverage,
} from '../i18n.js';
import { pumenCall, getWindowCaptureProtection, setWindowCaptureProtection } from '../bridge.js';
import { msym, lotusLogoSvg } from '../icons.js';
import { escHtml, showToast, copyText } from '../ui-helpers.js';

let stMcpClient = 'claude_desktop';
let stMcpTier = 'manage';
let stMcpPort = 17890;
let lastDoctorReport = null;

function captureModeLabel(mode) {
  if (mode === 'exclude_transparent') return t('settings.captureModeExclude');
  if (mode === 'monitor_black') return t('settings.captureModeBlack');
  return t('settings.captureModeNone');
}

function renderDoctorChecksHtml(report) {
  if (!report) {
    return `<p class="avk-muted">${escHtml(t('settings.doctorIdle'))}</p>`;
  }
  const checks = Array.isArray(report.checks) ? report.checks : [];
  if (!checks.length) {
    return `<p class="avk-muted">${escHtml(t('common.noData'))}</p>`;
  }
  return `
    <div class="avk-doctor-list">
      ${checks.map((ck) => {
        const st = String(ck.status || 'ok').toLowerCase();
        const chipCls = st === 'ok' || st === 'pass' ? 'avk-chip-success' : st === 'warn' ? 'avk-chip-warn' : 'avk-chip-error';
        const stLabel = st === 'ok' || st === 'pass' ? `✓ ${t('settings.doctorOk')}` : st === 'warn' ? `! ${t('settings.doctorWarn')}` : `× ${t('settings.doctorFail')}`;
        return `
          <div class="avk-doctor-item" data-doctor-check="${escHtml(ck.id || ck.category || '')}">
            <div class="avk-doctor-item-body">
              <div class="avk-chip-row">
                <span class="avk-mono-badge">${escHtml(ck.category || ck.id || 'Check')}</span>
                <strong>${escHtml(ck.summary || '')}</strong>
              </div>
              ${ck.detail ? `<span class="avk-muted">${escHtml(ck.detail)}</span>` : ''}
            </div>
            <span class="avk-chip ${chipCls}">${escHtml(stLabel)}</span>
          </div>
        `;
      }).join('')}
    </div>
  `;
}

function buildSettingsMcpJson(client, tier, port) {
  const safePort = Math.max(1024, Math.min(65535, Number(port) || 17890));
  const pumenUrl = `http://127.0.0.1:${safePort}`;
  const serverKey = client === 'antigravity' ? 'avalokite-browser-hypervisor' : 'avalokite';
  const cmd = client === 'claude_desktop' ? 'C:\\Avalokite\\avk-mcp.exe' : 'avk-mcp.exe';
  return JSON.stringify(
    {
      mcpServers: {
        [serverKey]: {
          command: cmd,
          args: ['--stdio', '--tier', tier, '--pumen-url', pumenUrl],
        },
      },
    },
    null,
    2
  );
}

export async function renderSettings(container, ctx) {
  const th = getThemeState();
  const curLocale = getLocale();
  const capStatus = await getWindowCaptureProtection().catch(() => ({
    requested_mode: 'none',
    applied_mode: 'none',
    dwm_enabled: true,
    degraded_to_monitor_black: false,
    supported: true,
    note: '',
  }));
  const activeCapMode = capStatus?.applied_mode || capStatus?.requested_mode || 'none';

  const swatchesHtml = AVK_ACCENT_PRESETS.map((pr) => {
    const active = th.seed.toUpperCase() === pr.seed.toUpperCase();
    const label = t(pr.nameKey) !== pr.nameKey ? t(pr.nameKey) : pr.fallbackName;
    return `
      <button type="button" class="avk-swatch-btn ${active ? 'active' : ''}" data-accent-seed="${pr.seed}" title="${escHtml(label)} (${pr.seed})">
        <span class="avk-swatch-dot" style="background:${pr.seed}" data-continuous-corners="circle"></span>
        <span class="avk-swatch-name">${escHtml(label)}</span>
        <span class="avk-swatch-hex avk-mono">${pr.seed}</span>
      </button>
    `;
  }).join('');

  const langCardsHtml = LOCALE_META.map((meta) => {
    const cov = getTranslationCoverage(meta.code);
    const active = curLocale === meta.code;
    return `
      <button type="button" class="avk-lang-card avk-status-card ${active ? 'active' : ''}" data-tone="${cov.complete ? 'success' : 'neutral'}" data-set-lang="${meta.code}" aria-pressed="${active}">
        <div class="avk-lang-card-head">
          <strong>${escHtml(meta.nativeName)}</strong>
          <span class="avk-chip ${active ? 'avk-chip-primary' : 'avk-chip-subtle'}">${escHtml(meta.shortTag)} · ${cov.percent}%</span>
        </div>
        <div class="avk-cov-bar" aria-hidden="true">
          <span class="avk-cov-fill" style="width:${cov.percent}%"></span>
        </div>
        <span class="avk-lang-cov-text">${escHtml(t('settings.langCoverage', cov))}</span>
      </button>
    `;
  }).join('');

  container.innerHTML = `
    <div class="avk-view avk-view-settings">
      <header class="avk-page-head">
        <div>
          <h1 class="avk-page-title">${msym('tune')}<span>${escHtml(t('settings.title'))}</span></h1>
          <p class="avk-page-sub">${escHtml(t('settings.subtitle'))}</p>
        </div>
      </header>

      <!-- Appearance & M3 Dynamic Color -->
      <section class="avk-panel">
        <h2 class="avk-panel-title">${msym('palette')}<span>${escHtml(t('settings.appearanceTitle'))}</span></h2>

        <div class="avk-setting-row">
          <div>
            <div class="avk-setting-label">${escHtml(t('settings.modeLabel'))}</div>
            <div class="avk-muted">${escHtml(th.resolved)} (${escHtml(th.appearance)})</div>
          </div>
          <div class="avk-seg" role="group" aria-label="${escHtml(t('settings.modeLabel'))}">
            <button type="button" class="avk-seg-btn ${th.appearance === 'system' ? 'active' : ''}" data-set-appearance="system">${msym('computer')}<span>${escHtml(t('settings.modeSystem'))}</span></button>
            <button type="button" class="avk-seg-btn ${th.appearance === 'light' ? 'active' : ''}" data-set-appearance="light">${msym('light_mode')}<span>${escHtml(t('settings.modeLight'))}</span></button>
            <button type="button" class="avk-seg-btn ${th.appearance === 'dark' ? 'active' : ''}" data-set-appearance="dark">${msym('dark_mode')}<span>${escHtml(t('settings.modeDark'))}</span></button>
          </div>
        </div>

        <div class="avk-setting-block">
          <div class="avk-panel-head">
            <div class="avk-setting-label">${escHtml(t('settings.accentLabel'))}</div>
            <span class="avk-chip avk-chip-subtle">${escHtml(th.hctActive ? t('settings.hctStatusActive') : t('settings.hctStatusFallback'))}</span>
          </div>
          <div class="avk-swatch-grid">${swatchesHtml}</div>
          <div class="avk-inline-form avk-custom-color-row">
            <label class="avk-inline-check">
              <span>${escHtml(t('settings.customColor'))}</span>
              <input type="color" id="stColorPicker" value="${escHtml(th.seed)}" aria-label="${escHtml(t('settings.customColor'))}" />
            </label>
            <input type="text" class="avk-mono avk-hex-input" id="stHexInput" value="${escHtml(th.seed)}" maxlength="7" />
            <button type="button" class="avk-btn avk-btn-tonal" id="stApplyHex">${escHtml(t('common.apply'))}</button>
            <button type="button" class="avk-btn avk-btn-text" id="stResetAccent">${msym('restart_alt')}<span>${escHtml(t('common.reset'))} (${DEFAULT_SEED})</span></button>
          </div>
        </div>

        <div class="avk-setting-row">
          <div>
            <div class="avk-setting-label">${escHtml(t('settings.motionLabel'))}</div>
            <div class="avk-muted">${escHtml(t('settings.motionHint'))}</div>
          </div>
          <div class="avk-seg" role="group" aria-label="${escHtml(t('settings.motionLabel'))}">
            <button type="button" class="avk-seg-btn ${th.motion === 'normal' ? 'active' : ''}" data-set-motion="normal">${escHtml(t('settings.motionNormal'))}</button>
            <button type="button" class="avk-seg-btn ${th.motion === 'reduced' ? 'active' : ''}" data-set-motion="reduced">${escHtml(t('settings.motionReduced'))}</button>
          </div>
        </div>
      </section>

      <!-- Wave 4: Control Center Window Capture Protection (AkashaVeil) -->
      <section class="avk-panel" id="stCaptureProtCard">
        <div class="avk-panel-head">
          <div>
            <h2 class="avk-panel-title">${msym('visibility_off')}<span>${escHtml(t('settings.captureTitle'))}</span></h2>
            <p class="avk-section-desc">${escHtml(t('settings.captureDesc'))}</p>
          </div>
          <span class="avk-chip ${activeCapMode === 'none' ? 'avk-chip-subtle' : capStatus?.degraded_to_monitor_black ? 'avk-chip-warn' : 'avk-chip-success'}" id="stCapProtBadge">
            ● ${escHtml(t('settings.captureApplied', { mode: captureModeLabel(activeCapMode) }))}
          </span>
        </div>
        <div class="avk-setting-row">
          <div class="avk-seg" role="group" aria-label="${escHtml(t('settings.captureTitle'))}">
            <button type="button" class="avk-seg-btn ${activeCapMode === 'none' ? 'active' : ''}" data-set-cap-prot="none">${escHtml(t('settings.captureModeNone'))}</button>
            <button type="button" class="avk-seg-btn ${activeCapMode === 'exclude_transparent' ? 'active' : ''}" data-set-cap-prot="exclude_transparent">${escHtml(t('settings.captureModeExclude'))}</button>
            <button type="button" class="avk-seg-btn ${activeCapMode === 'monitor_black' ? 'active' : ''}" data-set-cap-prot="monitor_black">${escHtml(t('settings.captureModeBlack'))}</button>
          </div>
          <span class="avk-muted" id="stCapProtNote">${escHtml(capStatus?.degraded_to_monitor_black ? t('settings.captureDegraded') : (capStatus?.note || ''))}</span>
        </div>
        <p class="avk-muted">${escHtml(t('settings.captureDisclosure'))}</p>
      </section>

      <!-- Wave 4: Offline Self-Diagnostics (system.doctor) -->
      <section class="avk-panel" id="stDoctorCard">
        <div class="avk-panel-head">
          <div>
            <h2 class="avk-panel-title">${msym('check_circle')}<span>${escHtml(t('settings.doctorTitle'))}</span></h2>
            <p class="avk-section-desc">${escHtml(t('settings.doctorDesc'))}</p>
          </div>
          <div class="avk-head-actions">
            <span class="avk-chip avk-chip-success">${msym('lock')}<span>${escHtml(t('settings.doctorOfflineBadge'))}</span></span>
            <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="stRunDoctorBtn">${msym('play_arrow')}<span>${escHtml(t('settings.doctorRunBtn'))}</span></button>
          </div>
        </div>
        <div id="stDoctorList">${renderDoctorChecksHtml(lastDoctorReport)}</div>
      </section>

      <!-- 8-Language Switcher with Honest Coverage -->
      <section class="avk-panel">
        <h2 class="avk-panel-title">${msym('translate')}<span>${escHtml(t('settings.langTitle'))}</span></h2>
        <p class="avk-section-desc">${escHtml(t('settings.langDesc'))}</p>
        <div class="avk-lang-grid">${langCardsHtml}</div>
      </section>

      <!-- MCP Client Config 1-Click Generator -->
      <section class="avk-panel" id="stMcpCard">
        <div class="avk-panel-head">
          <div>
            <h2 class="avk-panel-title">${msym('smart_toy')}<span>${escHtml(t('settings.mcpTitle'))}</span></h2>
            <p class="avk-section-desc">${escHtml(t('settings.mcpDesc'))}</p>
          </div>
          <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="stCopyMcpBtn">${msym('content_copy')}<span>${escHtml(t('common.copy'))} JSON</span></button>
        </div>
        <div class="avk-form-grid-3">
          <label class="avk-field">
            <span>${escHtml(t('open.mcpClient'))}</span>
            <select id="stMcpClient">
              <option value="claude_desktop" ${stMcpClient === 'claude_desktop' ? 'selected' : ''}>Claude Desktop</option>
              <option value="cursor" ${stMcpClient === 'cursor' ? 'selected' : ''}>Cursor</option>
              <option value="antigravity" ${stMcpClient === 'antigravity' ? 'selected' : ''}>Antigravity</option>
            </select>
          </label>
          <label class="avk-field">
            <span>${escHtml(t('open.mcpTier'))}</span>
            <select id="stMcpTier">
              <option value="readonly" ${stMcpTier === 'readonly' ? 'selected' : ''}>${escHtml(t('open.tier.readonly'))}</option>
              <option value="manage" ${stMcpTier === 'manage' ? 'selected' : ''}>${escHtml(t('open.tier.manage'))}</option>
              <option value="admin" ${stMcpTier === 'admin' ? 'selected' : ''}>${escHtml(t('open.tier.admin'))}</option>
            </select>
          </label>
          <label class="avk-field">
            <span>${escHtml(t('settings.mcpPort'))}</span>
            <input type="number" id="stMcpPort" min="1024" max="65535" value="${stMcpPort}" />
          </label>
        </div>
        <pre class="avk-code-box" id="stMcpCode">${escHtml(buildSettingsMcpJson(stMcpClient, stMcpTier, stMcpPort))}</pre>
      </section>

      <!-- About & Honest Technical Ceiling Disclosure -->
      <section class="avk-panel">
        <div class="avk-about-hero">
          ${lotusLogoSvg(48)}
          <div>
            <h2 class="avk-panel-title">${escHtml(t('settings.aboutTitle'))}</h2>
            <p class="avk-about-meta">${escHtml(t('settings.aboutMeta'))}</p>
            <p class="avk-muted">${escHtml(t('settings.aboutNotice'))}</p>
          </div>
        </div>

        <div class="avk-ceiling-box avk-status-card" data-tone="warn">
          <h3 class="avk-subhead">${msym('info')}<span>${escHtml(t('settings.ceilingTitle'))}</span></h3>
          <ul class="avk-ceiling-list">
            <li>${escHtml(t('settings.ceilingTls'))}</li>
            <li>${escHtml(t('settings.ceilingAcg'))}</li>
            <li>${escHtml(t('settings.ceilingAbe'))}</li>
            <li>${escHtml(t('settings.ceilingKernels'))}</li>
          </ul>
        </div>
      </section>
    </div>
  `;

  container.querySelectorAll('[data-set-appearance]').forEach((btn) => {
    btn.addEventListener('click', () => {
      setAppearance(btn.dataset.setAppearance);
      renderSettings(container, ctx);
    });
  });

  container.querySelectorAll('[data-accent-seed]').forEach((btn) => {
    btn.addEventListener('click', () => {
      setAccentSeed(btn.dataset.accentSeed);
      renderSettings(container, ctx);
    });
  });

  const colorPicker = container.querySelector('#stColorPicker');
  const hexInput = container.querySelector('#stHexInput');
  colorPicker?.addEventListener('input', () => {
    hexInput.value = colorPicker.value.toUpperCase();
    setAccentSeed(colorPicker.value);
  });
  colorPicker?.addEventListener('change', () => renderSettings(container, ctx));
  container.querySelector('#stApplyHex')?.addEventListener('click', () => {
    if (!setAccentSeed(hexInput.value)) {
      showToast('Invalid hex color (expected #RRGGBB)', 'warn');
      return;
    }
    renderSettings(container, ctx);
  });
  container.querySelector('#stResetAccent')?.addEventListener('click', () => {
    resetAccentToDefault();
    renderSettings(container, ctx);
  });

  container.querySelectorAll('[data-set-motion]').forEach((btn) => {
    btn.addEventListener('click', () => {
      setMotionPreference(btn.dataset.setMotion);
      renderSettings(container, ctx);
    });
  });

  container.querySelectorAll('[data-set-cap-prot]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const mode = btn.dataset.setCapProt;
      try {
        const res = await setWindowCaptureProtection(mode);
        const applied = res?.applied_mode || mode;
        container.querySelectorAll('[data-set-cap-prot]').forEach((b) => {
          b.classList.toggle('active', b.dataset.setCapProt === applied);
        });
        const badge = container.querySelector('#stCapProtBadge');
        if (badge) {
          badge.className = `avk-chip ${applied === 'none' ? 'avk-chip-subtle' : res?.degraded_to_monitor_black ? 'avk-chip-warn' : 'avk-chip-success'}`;
          badge.textContent = `● ${t('settings.captureApplied', { mode: captureModeLabel(applied) })}`;
        }
        const noteEl = container.querySelector('#stCapProtNote');
        if (noteEl) {
          noteEl.textContent = res?.degraded_to_monitor_black ? t('settings.captureDegraded') : (res?.note || '');
        }
        showToast(t('settings.captureApplied', { mode: captureModeLabel(applied) }), 'success');
      } catch (err) {
        showToast(err.message, 'error');
      }
    });
  });

  container.querySelector('#stRunDoctorBtn')?.addEventListener('click', async () => {
    const listEl = container.querySelector('#stDoctorList');
    if (listEl) listEl.innerHTML = `<p class="avk-muted">${escHtml(t('common.loading'))}</p>`;
    try {
      const rep = await pumenCall('system.doctor', {});
      lastDoctorReport = rep;
      if (listEl) listEl.innerHTML = renderDoctorChecksHtml(rep);
      showToast(`${t('settings.doctorTitle')} ✓`, 'success');
    } catch (err) {
      if (listEl) listEl.innerHTML = `<p class="avk-warn-text">${escHtml(err.message)}</p>`;
      showToast(err.message, 'error');
    }
  });

  container.querySelectorAll('[data-set-lang]').forEach((btn) => {
    btn.addEventListener('click', () => {
      setLocale(btn.dataset.setLang);
    });
  });

  const refreshMcpSnippet = () => {
    stMcpClient = container.querySelector('#stMcpClient')?.value || 'claude_desktop';
    stMcpTier = container.querySelector('#stMcpTier')?.value || 'manage';
    stMcpPort = Math.max(1024, Math.min(65535, Number(container.querySelector('#stMcpPort')?.value) || 17890));
    const codeEl = container.querySelector('#stMcpCode');
    if (codeEl) codeEl.textContent = buildSettingsMcpJson(stMcpClient, stMcpTier, stMcpPort);
  };
  container.querySelector('#stMcpClient')?.addEventListener('change', refreshMcpSnippet);
  container.querySelector('#stMcpTier')?.addEventListener('change', refreshMcpSnippet);
  container.querySelector('#stMcpPort')?.addEventListener('input', refreshMcpSnippet);
  container.querySelector('#stCopyMcpBtn')?.addEventListener('click', () => {
    const snippet = container.querySelector('#stMcpCode')?.textContent || '';
    copyText(snippet, t('common.copied'));
  });
}
