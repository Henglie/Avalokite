/*
 * app.js - Avalokite (观世音) v0.0.2 Browser Hypervisor Workbench shell controller.
 * Mounts self-implemented M3 UI, continuous corners, Yangliu-Qing dynamic color,
 * 8-language i18n, dual-mode Pumen bridge, frameless window chrome, and all 7 views.
 */
import { detectBridge, getBridgeMode, onBridgeModeChange, pumenCall } from './bridge.js';
import { initTheme, cycleAppearance, getThemeState, onThemeChange } from './theme.js';
import {
  initLocale,
  t,
  getLocale,
  getLocaleMeta,
  setLocale,
  onLocaleChange,
  LOCALE_META,
  getTranslationCoverage,
} from './i18n.js';
import { msym, lotusLogoSvg } from './icons.js';
import { escHtml, openOverlay, showToast } from './ui-helpers.js';

import { renderDashboard } from './views/dashboard.js';
import { renderAvatars, openAvatarEditor } from './views/avatars.js';
import { renderKernels } from './views/kernels.js';
import { renderGeek } from './views/geek.js';
import { renderOpenAccess } from './views/open-access.js';
import { renderSchedule } from './views/schedule.js';
import { renderSettings } from './views/settings.js';

const APP_VERSION = '0.0.2';

const NAV_ITEMS = [
  { id: 'dashboard', labelKey: 'nav.dashboard', icon: 'grid_view', render: renderDashboard },
  { id: 'avatars', labelKey: 'nav.avatars', icon: 'devices', render: renderAvatars },
  { id: 'kernels', labelKey: 'nav.kernels', icon: 'memory', render: renderKernels },
  { id: 'geek', labelKey: 'nav.geek', icon: 'terminal', render: renderGeek },
  { id: 'openAccess', labelKey: 'nav.openAccess', icon: 'electrical_services', render: renderOpenAccess },
  { id: 'schedule', labelKey: 'nav.schedule', icon: 'schedule', render: renderSchedule },
  { id: 'settings', labelKey: 'nav.settings', icon: 'tune', render: renderSettings },
];

let activeView = readPref('avk.activeView', 'dashboard');
if (!NAV_ITEMS.some((n) => n.id === activeView)) activeView = 'dashboard';

let drawerOpen = false;
let geekTargetAvatarId = '';
let langMenuOpen = false;
let activeChooserPendingId = null;
let lastPendingId = null;
let pendingPollTimer = null;
let winMaximized = false;
let winSyncTimer = null;

function readPref(key, fallback) {
  try {
    const v = window.localStorage.getItem(key);
    return v == null ? fallback : v;
  } catch {
    return fallback;
  }
}

function writePref(key, value) {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    // Ignore storage errors.
  }
}

const ctx = {
  navigate(viewId) {
    if (!NAV_ITEMS.some((n) => n.id === viewId)) return;
    activeView = viewId;
    writePref('avk.activeView', viewId);
    closeDrawer();
    renderNav();
    renderActiveView();
  },
  refresh() {
    renderActiveView();
  },
  getGeekTarget() {
    return geekTargetAvatarId;
  },
  setGeekTarget(id) {
    geekTargetAvatarId = id || '';
  },
  openIncomingLinkChooser(pendingItem) {
    return openIncomingLinkChooser(pendingItem);
  },
  triggerDemoLinkChooser(customUrl) {
    return triggerDemoLinkChooser(customUrl);
  },
};

/* ───────────────────────── DOM Refs ───────────────────────── */

const els = {
  topbar: document.getElementById('avkTopbar'),
  resizeEdges: document.getElementById('avkResizeEdges'),
  brandLogo: document.getElementById('brandLogo'),
  brandTitle: document.getElementById('brandTitle'),
  brandSub: document.getElementById('brandSub'),
  brandVer: document.getElementById('brandVer'),
  btnDrawer: document.getElementById('btnDrawer'),
  drawerMask: document.getElementById('navDrawerMask'),
  sidenav: document.getElementById('sidenav'),
  workspace: document.getElementById('workspace'),
  modeBadge: document.getElementById('bridgeModeBadge'),
  btnNewTop: document.getElementById('btnNewAvatarTop'),
  btnLang: document.getElementById('btnLang'),
  btnTheme: document.getElementById('btnTheme'),
  langPopover: document.getElementById('langPopover'),
  btnWinMin: document.getElementById('btnWinMin'),
  btnWinMax: document.getElementById('btnWinMax'),
  btnWinClose: document.getElementById('btnWinClose'),
};

/* ───────────────────────── Frameless Window Chrome ───────────────────────── */

const NON_DRAG_SELECTOR =
  'button, a, input, select, textarea, .avk-lang-popover, .avk-win-controls';

function isTauriRuntime() {
  return Boolean(window.__TAURI_INTERNALS__ && typeof window.__TAURI_INTERNALS__.invoke === 'function');
}

function isChromeForced() {
  return /[?&]chrome=1(?:&|$)/.test(window.location.search || '');
}

async function invokeWindowCmd(cmd, args = {}) {
  if (!isTauriRuntime()) return null;
  try {
    return await window.__TAURI_INTERNALS__.invoke(cmd, args);
  } catch {
    return null;
  }
}

function renderWindowControls() {
  const root = document.documentElement;
  if (winMaximized) {
    root.setAttribute('data-maximized', 'true');
  } else {
    root.removeAttribute('data-maximized');
  }

  if (els.btnWinMin) {
    els.btnWinMin.innerHTML = msym('minimize');
    els.btnWinMin.title = t('win.minimize');
    els.btnWinMin.setAttribute('aria-label', t('win.minimize'));
  }
  if (els.btnWinMax) {
    const maxLabel = winMaximized ? t('win.restore') : t('win.maximize');
    els.btnWinMax.innerHTML = msym(winMaximized ? 'restore' : 'maximize');
    els.btnWinMax.title = maxLabel;
    els.btnWinMax.setAttribute('aria-label', maxLabel);
  }
  if (els.btnWinClose) {
    els.btnWinClose.innerHTML = msym('close');
    els.btnWinClose.title = t('win.close');
    els.btnWinClose.setAttribute('aria-label', t('win.close'));
  }
}

async function syncWindowMaximizedState() {
  if (!isTauriRuntime()) return;
  const maximized = await invokeWindowCmd('window_is_maximized');
  if (typeof maximized === 'boolean' && maximized !== winMaximized) {
    winMaximized = maximized;
    renderWindowControls();
  }
}

async function toggleWindowMaximize() {
  if (isTauriRuntime()) {
    const next = await invokeWindowCmd('window_toggle_maximize');
    winMaximized = typeof next === 'boolean' ? next : !winMaximized;
  } else {
    winMaximized = !winMaximized;
  }
  renderWindowControls();
}

function initWindowChrome() {
  const frameless = isTauriRuntime() || isChromeForced();
  if (frameless) {
    document.documentElement.dataset.chrome = 'frameless';
  }
  renderWindowControls();

  if (!frameless) return;

  els.btnWinMin?.addEventListener('click', () => {
    invokeWindowCmd('window_minimize');
  });
  els.btnWinMax?.addEventListener('click', () => {
    toggleWindowMaximize();
  });
  els.btnWinClose?.addEventListener('click', () => {
    invokeWindowCmd('window_close');
  });

  els.topbar?.addEventListener('mousedown', (ev) => {
    if (ev.button !== 0) return;
    if (ev.target.closest?.(NON_DRAG_SELECTOR)) return;
    if (ev.detail === 1 && isTauriRuntime()) {
      invokeWindowCmd('window_start_dragging');
    }
  });

  els.topbar?.addEventListener('dblclick', (ev) => {
    if (ev.target.closest?.(NON_DRAG_SELECTOR)) return;
    toggleWindowMaximize();
  });

  els.resizeEdges?.querySelectorAll('[data-resize]').forEach((edge) => {
    edge.addEventListener('mousedown', (ev) => {
      if (ev.button !== 0 || winMaximized) return;
      ev.preventDefault();
      const direction = edge.dataset.resize;
      if (direction) {
        invokeWindowCmd('window_start_resize_dragging', { direction });
      }
    });
  });

  if (isTauriRuntime()) {
    syncWindowMaximizedState();
    window.addEventListener('resize', () => {
      if (winSyncTimer) clearTimeout(winSyncTimer);
      winSyncTimer = setTimeout(() => {
        syncWindowMaximizedState();
      }, 90);
    });
  }
}

/* ───────────────────────── Shell Rendering ───────────────────────── */

function renderTopbarChrome() {
  if (els.brandLogo) els.brandLogo.innerHTML = lotusLogoSvg(26);
  if (els.brandTitle) els.brandTitle.textContent = t('app.name');
  if (els.brandSub) els.brandSub.textContent = t('app.subtitle');
  if (els.brandVer) els.brandVer.textContent = `v${APP_VERSION}`;

  if (els.btnDrawer) {
    els.btnDrawer.innerHTML = msym('density_medium');
    els.btnDrawer.setAttribute('aria-label', t('topbar.menuToggle'));
    els.btnDrawer.title = t('topbar.menuToggle');
  }

  if (els.btnNewTop) {
    els.btnNewTop.innerHTML = `${msym('add')}<span class="avk-topbar-btn-label">${escHtml(t('topbar.newAvatar'))}</span>`;
    els.btnNewTop.title = t('topbar.newAvatar');
  }

  const meta = getLocaleMeta();
  if (els.btnLang) {
    els.btnLang.innerHTML = `${msym('translate')}<span class="avk-topbar-btn-label">${escHtml(meta.shortTag)}</span>`;
    els.btnLang.title = t('topbar.language');
    els.btnLang.setAttribute('aria-label', t('topbar.language'));
  }

  const th = getThemeState();
  const themeIcon = th.appearance === 'light' ? 'light_mode' : th.appearance === 'dark' ? 'dark_mode' : 'computer';
  if (els.btnTheme) {
    els.btnTheme.innerHTML = msym(themeIcon);
    els.btnTheme.title = `${t('topbar.themeToggle')} (${th.appearance})`;
    els.btnTheme.setAttribute('aria-label', t('topbar.themeToggle'));
  }

  renderModeBadge();
  renderLangPopover();
  renderWindowControls();
}

function renderModeBadge() {
  if (!els.modeBadge) return;
  const mode = getBridgeMode();
  const label = mode === 'tauri'
    ? t('topbar.modeTauri')
    : mode === 'http'
      ? t('topbar.modeHttp')
      : t('topbar.modePreview');
  els.modeBadge.className = `avk-mode-pill avk-mode-${mode}`;
  els.modeBadge.textContent = `● ${label}`;
  els.modeBadge.title = mode === 'preview' ? t('topbar.modePreviewTip') : `${label} (v${APP_VERSION})`;
}

function renderLangPopover() {
  if (!els.langPopover) return;
  const cur = getLocale();
  els.langPopover.innerHTML = LOCALE_META.map((m) => {
    const cov = getTranslationCoverage(m.code);
    return `
      <button type="button" class="lang-menu-item ${cur === m.code ? 'active' : ''}" data-locale="${m.code}" data-pick-lang="${m.code}">
        <span class="lang-menu-name">${escHtml(m.nativeName)}</span>
        <span class="lang-menu-tag">${cov.percent}%</span>
      </button>
    `;
  }).join('');
  els.langPopover.querySelectorAll('[data-pick-lang]').forEach((btn) => {
    btn.addEventListener('click', () => {
      setLocale(btn.dataset.pickLang);
      closeLangPopover();
    });
  });
}

function toggleLangPopover() {
  langMenuOpen = !langMenuOpen;
  if (els.langPopover) els.langPopover.hidden = !langMenuOpen;
  els.btnLang?.setAttribute('aria-expanded', String(langMenuOpen));
}

function closeLangPopover() {
  langMenuOpen = false;
  if (els.langPopover) els.langPopover.hidden = true;
  els.btnLang?.setAttribute('aria-expanded', 'false');
}

function renderNav() {
  if (!els.sidenav) return;
  els.sidenav.classList.remove('collapsed');
  els.sidenav.classList.toggle('drawer-open', drawerOpen);
  if (els.drawerMask) els.drawerMask.classList.toggle('show', drawerOpen);
  els.btnDrawer?.setAttribute('aria-expanded', String(drawerOpen));

  els.sidenav.innerHTML = `
    <div class="avk-nav-list" role="navigation" aria-label="Main views">
      ${NAV_ITEMS.map((item, idx) => `
        <button type="button" class="nav-item avk-nav-item ${activeView === item.id ? 'on' : ''}" data-nav-view="${item.id}" aria-current="${activeView === item.id ? 'page' : 'false'}" title="${escHtml(t(item.labelKey))} (Alt+${idx + 1})">
          <span class="avk-nav-icon">${msym(item.icon)}</span>
          <span class="nav-label avk-nav-label">${escHtml(t(item.labelKey))}</span>
        </button>
      `).join('')}
    </div>
    <div class="avk-sidenav-footer">
      <span class="avk-nav-foot-ver">v${APP_VERSION}</span>
    </div>
  `;

  els.sidenav.querySelectorAll('[data-nav-view]').forEach((btn) => {
    btn.addEventListener('click', () => ctx.navigate(btn.dataset.navView));
  });
}

function closeDrawer() {
  if (!drawerOpen) return;
  drawerOpen = false;
  els.sidenav?.classList.remove('drawer-open');
  els.drawerMask?.classList.remove('show');
  els.btnDrawer?.setAttribute('aria-expanded', 'false');
}

async function renderActiveView() {
  if (!els.workspace) return;
  const item = NAV_ITEMS.find((n) => n.id === activeView) || NAV_ITEMS[0];
  document.title = `${t(item.labelKey)} · ${t('app.nameFull')}`;
  await item.render(els.workspace, ctx);
  // Trigger continuous corners refresh on newly rendered view elements.
  window.M3UI?.refreshCorners?.(els.workspace);
}

/* ───────────────────────── Incoming Link Chooser Modal & Poller ───────────────────────── */

async function openIncomingLinkChooser(pendingItem) {
  const pendingId = String(pendingItem?.pending_id || pendingItem?.id || `pend-${Date.now()}`);
  const url = String(pendingItem?.url || '');
  if (!url) return;
  if (activeChooserPendingId === pendingId) return;
  activeChooserPendingId = pendingId;

  const avData = await pumenCall('avatar.list').catch(() => ({ avatars: [], states: [] }));
  const avatars = avData.avatars || [];
  const runningIds = new Set((avData.states || []).filter((st) => st.running).map((st) => st.avatar_id));
  let pickedAvatarId = avatars[0]?.id || '';

  const dlg = openOverlay({
    title: t('chooser.title'),
    subtitle: t('chooser.subtitle'),
    variant: 'modal',
    closeLabel: t('common.close'),
    onClose: () => {
      if (activeChooserPendingId === pendingId) activeChooserPendingId = null;
    },
    bodyHtml: `
      <div class="avk-stack-sm">
        <pre class="avk-code-box">${escHtml(url)}</pre>
        <span class="avk-field-label">${escHtml(t('chooser.pickAvatar'))}</span>
        ${avatars.length ? `
          <div class="avk-chooser-list" role="radiogroup" aria-label="${escHtml(t('chooser.pickAvatar'))}">
            ${avatars.map((av, idx) => {
              const isRun = runningIds.has(av.id);
              return `
                <label class="avk-chooser-card ${idx === 0 ? 'is-picked' : ''}" data-chooser-card="${escHtml(av.id)}">
                  <input type="radio" name="avk_chooser_avatar" value="${escHtml(av.id)}" ${idx === 0 ? 'checked' : ''} />
                  <div class="avk-chooser-card-body">
                    <strong>${escHtml(av.name)}</strong>
                    <div class="avk-chooser-card-meta">
                      <span class="avk-chip avk-chip-subtle">${escHtml(av.dojo || '默认道场')}</span>
                      <span class="avk-chip avk-chip-subtle">${escHtml(av.kernel?.kind || 'chromium')}</span>
                      <span class="avk-chip ${isRun ? 'avk-chip-success' : 'avk-chip-neutral'}">● ${escHtml(isRun ? t('common.running') : t('common.stopped'))}</span>
                    </div>
                  </div>
                </label>
              `;
            }).join('')}
          </div>
        ` : `<p class="avk-muted">${escHtml(t('chooser.noAvatars'))}</p>`}
        <label class="avk-toggle-row">
          <input type="checkbox" id="avkChooserRemember" />
          <span>${escHtml(t('chooser.rememberHost'))}</span>
        </label>
      </div>
    `,
    footerHtml: `
      <button type="button" class="avk-btn avk-btn-text" data-chooser-dismiss>${escHtml(t('chooser.dismissBtn'))}</button>
      <button type="button" class="avk-btn avk-btn-filled" data-chooser-open ${avatars.length ? '' : 'disabled'}>${msym('link')}<span>${escHtml(t('chooser.openBtn'))}</span></button>
    `,
  });

  dlg.body.querySelectorAll('input[name="avk_chooser_avatar"]').forEach((rad) => {
    rad.addEventListener('change', () => {
      pickedAvatarId = rad.value;
      dlg.body.querySelectorAll('[data-chooser-card]').forEach((card) => {
        card.classList.toggle('is-picked', card.dataset.chooserCard === pickedAvatarId);
      });
    });
  });

  dlg.footer.querySelector('[data-chooser-dismiss]')?.addEventListener('click', async () => {
    try {
      await pumenCall('route.resolve_pending', { pending_id: pendingId, dismiss: true, url });
    } catch {
      // Ignore if simulated or already resolved.
    }
    showToast(t('chooser.dismissedToast'), 'info');
    dlg.close();
  });

  dlg.footer.querySelector('[data-chooser-open]')?.addEventListener('click', async () => {
    if (!pickedAvatarId) return;
    const remember_host_rule = Boolean(dlg.body.querySelector('#avkChooserRemember')?.checked);
    try {
      await pumenCall('route.resolve_pending', {
        pending_id: pendingId,
        avatar_id: pickedAvatarId,
        remember_host_rule,
        dismiss: false,
        url,
      });
      const av = avatars.find((x) => x.id === pickedAvatarId);
      showToast(t('chooser.resolvedToast', { name: av ? av.name : pickedAvatarId }), 'success');
      dlg.close();
      if (activeView === 'kernels') ctx.refresh();
    } catch (err) {
      showToast(err.message, 'error');
    }
  });
}

async function triggerDemoLinkChooser(customUrl = '') {
  const demoUrl = String(customUrl || '').trim() || 'https://example.org/share/demo123';
  try {
    const res = await pumenCall('route.dispatch', { url: demoUrl });
    if (res && res.action === 'ask_chooser') {
      await openIncomingLinkChooser({
        pending_id: res.pending_id || `demo-${Date.now()}`,
        url: res.url || demoUrl,
        matched_rule: res.matched_rule?.name || '',
      });
      return;
    }
  } catch {
    // Fall back to direct modal preview.
  }
  await openIncomingLinkChooser({
    pending_id: `demo-${Date.now()}`,
    url: demoUrl,
  });
}

async function pollPendingRoutes() {
  const mode = getBridgeMode();
  if (mode !== 'tauri' && mode !== 'http') return;
  if (activeChooserPendingId) return;
  try {
    const res = await pumenCall('route.pending_list');
    const list = Array.isArray(res) ? res : (res?.pending || res?.items || []);
    if (list.length > 0) {
      const nextItem = list[0];
      const nextId = String(nextItem?.pending_id || nextItem?.id || '');
      if (nextId && nextId !== lastPendingId) {
        lastPendingId = nextId;
        if (window.__TAURI_INTERNALS__ && typeof window.__TAURI_INTERNALS__.invoke === 'function') {
          await invokeWindowCmd('window_bring_to_front');
        }
      }
      await openIncomingLinkChooser(nextItem);
    }
  } catch {
    // Silently ignore transient polling errors.
  }
}

function startPendingRoutePoller() {
  if (pendingPollTimer) clearInterval(pendingPollTimer);
  pollPendingRoutes();
  pendingPollTimer = setInterval(pollPendingRoutes, 1500);
}

/* ───────────────────────── Bootstrap & Global Listeners ───────────────────────── */

async function bootstrap() {
  initLocale();
  await initTheme();

  // Initialize first-frame continuous corners runtime.
  if (window.__EBCTFContinuousCorners?.setupContinuousCorners) {
    window.__EBCTFContinuousCorners.setupContinuousCorners();
  }

  renderTopbarChrome();
  renderNav();
  initWindowChrome();

  await detectBridge();
  renderModeBadge();

  onBridgeModeChange(() => renderModeBadge());
  onThemeChange(() => renderTopbarChrome());
  onLocaleChange(() => {
    renderTopbarChrome();
    renderNav();
    renderActiveView();
  });

  // Topbar actions
  els.btnDrawer?.addEventListener('click', () => {
    drawerOpen = !drawerOpen;
    renderNav();
  });
  els.drawerMask?.addEventListener('click', closeDrawer);
  window.addEventListener('resize', () => {
    if (window.innerWidth >= 760 && drawerOpen) closeDrawer();
  });
  els.btnTheme?.addEventListener('click', () => cycleAppearance());
  els.btnLang?.addEventListener('click', (e) => {
    e.stopPropagation();
    toggleLangPopover();
  });
  els.btnNewTop?.addEventListener('click', () => openAvatarEditor(ctx, null));

  document.addEventListener('click', (ev) => {
    if (langMenuOpen && !els.langPopover?.contains(ev.target) && ev.target !== els.btnLang) {
      closeLangPopover();
    }
  });

  document.addEventListener('keydown', (ev) => {
    if (ev.key === 'Escape') {
      closeLangPopover();
      closeDrawer();
      return;
    }
    if (ev.altKey && !ev.ctrlKey && !ev.metaKey && /^[1-7]$/.test(ev.key)) {
      const idx = Number(ev.key) - 1;
      if (NAV_ITEMS[idx]) {
        ev.preventDefault();
        ctx.navigate(NAV_ITEMS[idx].id);
      }
    }
  });

  await renderActiveView();
  startPendingRoutePoller();
}

bootstrap().catch((err) => {
  console.error('Avalokite UI bootstrap failed:', err);
});
