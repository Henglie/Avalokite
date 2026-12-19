/*
 * views/geek.js - View 4: 极客与调试 (Geek & DevTools)
 * Target running avatar selector,
 * Non-stealing Agent Live View (CDP screenshot + click/type/key + AI Agent Structured DOM Tree & Ref actions),
 * One-Click Identity Self-Check (Expected vs Actual PASS/DIFF/SKIP table),
 * Live Page HTML Replacement + JS Eval / Raw CDP Console,
 * Local Micro-Proxy Rewrite Rules (headers/strip/partial body/disable_cache) & Traffic Log + Seclusion toggle,
 * Process Tree (Suspend/Resume) + Anti-Cheat Safety Guard Read-Only Modules / Memory Map / Memory Pattern Search / Hex Preview.
 */
import { pumenCall } from '../bridge.js';
import { t } from '../i18n.js';
import { msym } from '../icons.js';
import { escHtml, formatBytes, shortTime, showToast, copyText, downloadFile, downloadBase64File } from '../ui-helpers.js';

const AGENT_ACT_ACTIONS = [
  'click', 'double_click', 'right_click', 'hover', 'focus',
  'type', 'fill', 'press', 'select_option', 'check', 'uncheck',
  'upload_file', 'back', 'forward', 'reload',
];

const RESOURCE_BLOCK_TYPES = ['image', 'stylesheet', 'font', 'media', 'beacon'];

function formatHostOverridesText(obj) {
  if (!obj || typeof obj !== 'object') return '';
  return Object.entries(obj).map(([k, v]) => `${k}=${v}`).join('\n');
}

function parseHostOverridesText(text) {
  const out = {};
  for (const raw of String(text || '').split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith('#')) continue;
    const eq = line.indexOf('=');
    if (eq > 0) {
      const k = line.slice(0, eq).trim();
      const v = line.slice(eq + 1).trim();
      if (k && v) out[k] = v;
    } else {
      const parts = line.split(/\s+/);
      if (parts.length >= 2) out[parts[0].trim()] = parts[1].trim();
    }
  }
  return out;
}

function renderFastFetchMarkup() {
  return `
    <section class="avk-panel" id="gkFastFetchPanel">
      <div class="avk-panel-head">
        <h3 class="avk-panel-title">${msym('bolt')}<span>${escHtml(t('geek.fastFetchTitle'))}</span></h3>
        <span class="avk-chip avk-chip-success">${escHtml(t('geek.fastFetchZeroBrowserBadge'))}</span>
      </div>
      <div class="avk-inline-form">
        <input type="url" class="avk-mono" id="gkFastUrl" value="https://example.org/" placeholder="${escHtml(t('geek.fastUrlPlaceholder'))}" />
        <select id="gkFastMode" aria-label="${escHtml(t('geek.fastMode'))}">
          <option value="markdown">markdown</option>
          <option value="structured">structured</option>
          <option value="html">html</option>
          <option value="raw">raw</option>
        </select>
        <select id="gkFastStripMode" aria-label="${escHtml(t('geek.mdStripMode'))}">
          <option value="clutter">clutter</option>
          <option value="shell">shell</option>
          <option value="none">none</option>
        </select>
        <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="gkFastRunBtn">${msym('bolt')}<span>${escHtml(t('geek.fastRunBtn'))}</span></button>
      </div>
      <div class="avk-check-grid">
        <label class="avk-inline-check"><input type="checkbox" id="gkFastPreferMd" checked /><span>${escHtml(t('geek.fastPreferMd'))}</span></label>
        <label class="avk-inline-check"><input type="checkbox" id="gkFastSsrf" checked /><span>${escHtml(t('geek.fastBlockPrivate'))}</span></label>
        <label class="avk-inline-check"><input type="checkbox" id="gkFastEasylist" /><span>${escHtml(t('geek.fastEasylist'))}</span></label>
      </div>
      <div class="avk-inline-form">
        <input type="text" class="avk-mono" id="gkFastSessionId" placeholder="${escHtml(t('geek.fastSessionPlaceholder'))}" />
        <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="gkFastSessionListBtn">${msym('refresh')}<span>${escHtml(t('geek.fastSessionListBtn'))}</span></button>
        <button type="button" class="avk-btn avk-btn-text avk-btn-sm" id="gkFastSessionClearBtn">${msym('delete_sweep')}<span>${escHtml(t('geek.fastSessionClearBtn'))}</span></button>
        <button type="button" class="avk-btn avk-btn-text avk-btn-sm" id="gkFastCopyBtn">${msym('content_copy')}<span>${escHtml(t('common.copy'))}</span></button>
      </div>
      <div id="gkFastSessionMeta" class="avk-chip-row"></div>
      <div id="gkFastMeta" class="avk-chip-row"></div>
      <div id="gkFastLinks" class="avk-chip-row"></div>
      <pre id="gkFastOut" class="avk-code-box avk-code-compact">—</pre>
    </section>
  `;
}

function mountFastFetchLab(hostEl) {
  if (!hostEl) return;
  hostEl.innerHTML = renderFastFetchMarkup();

  const metaEl = hostEl.querySelector('#gkFastMeta');
  const linksEl = hostEl.querySelector('#gkFastLinks');
  const outEl = hostEl.querySelector('#gkFastOut');
  const sessMetaEl = hostEl.querySelector('#gkFastSessionMeta');

  const refreshSessions = async () => {
    try {
      const res = await pumenCall('fast.session_list', {});
      const list = Array.isArray(res) ? res : (res?.sessions || []);
      if (!list.length) {
        sessMetaEl.innerHTML = `<span class="avk-muted">${escHtml(t('geek.fastSessionEmpty'))}</span>`;
        return;
      }
      sessMetaEl.innerHTML = list.map((it) => `
        <span class="avk-mono-badge">${escHtml(it.session_id)} (${it.cookie_count ?? 0} cookies)</span>
      `).join('');
    } catch (err) {
      sessMetaEl.innerHTML = `<span class="avk-warn-text">${escHtml(err.message)}</span>`;
    }
  };

  hostEl.querySelector('#gkFastRunBtn')?.addEventListener('click', async () => {
    const url = (hostEl.querySelector('#gkFastUrl')?.value || '').trim();
    if (!url) return showToast(t('geek.fastUrlPlaceholder'), 'warn');
    const mode = hostEl.querySelector('#gkFastMode')?.value || 'markdown';
    const strip_mode = hostEl.querySelector('#gkFastStripMode')?.value || 'clutter';
    const prefer_markdown = Boolean(hostEl.querySelector('#gkFastPreferMd')?.checked);
    const block_private_networks = Boolean(hostEl.querySelector('#gkFastSsrf')?.checked);
    const easylist_enabled = Boolean(hostEl.querySelector('#gkFastEasylist')?.checked);
    const session_id = (hostEl.querySelector('#gkFastSessionId')?.value || '').trim() || undefined;

    outEl.textContent = t('common.loading');
    try {
      const res = await pumenCall('fast.fetch', {
        url,
        mode,
        strip_mode,
        prefer_markdown,
        block_private_networks,
        easylist_enabled,
        session_id,
      });
      const status = res.status ?? res.http_status ?? 200;
      const statusCls = status >= 200 && status < 300 ? 'avk-chip-success' : status >= 400 ? 'avk-chip-error' : 'avk-chip-warn';
      metaEl.innerHTML = [
        `<span class="avk-chip ${statusCls}">HTTP ${escHtml(status)}</span>`,
        `<span class="avk-chip avk-chip-subtle">${escHtml(res.elapsed_ms ?? 0)} ms</span>`,
        `<span class="avk-chip avk-chip-primary">source: ${escHtml(res.source || mode)}</span>`,
        `<span class="avk-chip avk-chip-subtle">${escHtml(formatBytes(res.byte_len || 0))}</span>`,
        res.cookies_stored ? `<span class="avk-chip avk-chip-subtle">cookies: +${res.cookies_stored}</span>` : '',
        res.truncated ? `<span class="avk-chip avk-chip-warn">truncated</span>` : '',
      ].join('');

      const links = Array.isArray(res.link_headers) ? res.link_headers : [];
      linksEl.innerHTML = links.length
        ? `<span class="avk-muted">${escHtml(t('geek.fastLinkHeadersLabel'))}:</span>` +
          links.slice(0, 4).map((ln) => {
            const rel = ln.rel || 'link';
            const uri = ln.uri || ln.href || ln.url || '';
            const tp = ln.type ? ` (${ln.type})` : '';
            return `<span class="avk-mono-badge" title="${escHtml(uri)}">rel=${escHtml(rel)}${escHtml(tp)}</span>`;
          }).join('')
        : '';

      if (res.markdown != null) {
        outEl.textContent = res.markdown;
      } else if (res.structured_data != null) {
        outEl.textContent = JSON.stringify(res.structured_data, null, 2);
      } else if (res.body != null) {
        outEl.textContent = res.body;
      } else if (res.content != null) {
        outEl.textContent = res.content;
      } else {
        outEl.textContent = JSON.stringify(res, null, 2);
      }
      if (session_id) refreshSessions();
      showToast(`fast.fetch HTTP ${status} (${res.elapsed_ms ?? 0} ms)`, 'success');
    } catch (err) {
      metaEl.innerHTML = `<span class="avk-chip avk-chip-error">× ${escHtml(err.message)}</span>`;
      linksEl.innerHTML = '';
      outEl.textContent = `Error: ${err.message}`;
      showToast(err.message, 'error');
    }
  });

  hostEl.querySelector('#gkFastSessionListBtn')?.addEventListener('click', refreshSessions);
  hostEl.querySelector('#gkFastSessionClearBtn')?.addEventListener('click', async () => {
    const session_id = (hostEl.querySelector('#gkFastSessionId')?.value || '').trim() || undefined;
    try {
      const res = await pumenCall('fast.session_clear', session_id ? { session_id } : {});
      showToast(`${t('geek.fastSessionClearBtn')} (${res.cleared ?? 0})`, 'success');
      refreshSessions();
    } catch (err) {
      showToast(err.message, 'error');
    }
  });
  hostEl.querySelector('#gkFastCopyBtn')?.addEventListener('click', () => {
    const txt = outEl?.textContent || '';
    if (!txt || txt === '—') return;
    copyText(txt, t('common.copied'));
  });
}

let activeSubTab = 'agent';

export async function renderGeek(container, ctx) {
  container.innerHTML = `<div class="avk-loading">${escHtml(t('common.loading'))}</div>`;

  const data = await pumenCall('avatar.list').catch(() => ({ avatars: [], states: [] }));
  const avatars = data.avatars || [];
  const runningStates = (data.states || []).filter((s) => s.running);
  const runningAvatars = runningStates
    .map((st) => ({ st, av: avatars.find((a) => a.id === st.avatar_id) }))
    .filter((x) => Boolean(x.av));

  let targetId = ctx.getGeekTarget();
  if (!targetId || !runningAvatars.some((x) => x.av.id === targetId)) {
    targetId = runningAvatars[0] ? runningAvatars[0].av.id : '';
    ctx.setGeekTarget(targetId);
  }

  const currentPair = runningAvatars.find((x) => x.av.id === targetId) || null;

  container.innerHTML = `
    <div class="avk-view avk-view-geek">
      <header class="avk-page-head">
        <div>
          <h1 class="avk-page-title">${msym('terminal')}<span>${escHtml(t('geek.title'))}</span></h1>
          <p class="avk-page-sub">${escHtml(t('geek.subtitle'))}</p>
        </div>
        <div class="avk-head-actions">
          ${runningAvatars.length ? `
            <select id="geekTargetSelect" aria-label="${escHtml(t('geek.targetAvatar'))}">
              ${runningAvatars.map(({ av, st }) => `
                <option value="${escHtml(av.id)}" ${av.id === targetId ? 'selected' : ''}>
                  ${escHtml(av.name)} (PID ${st.pid}${st.cdp_port ? ` · CDP :${st.cdp_port}` : ''})
                </option>
              `).join('')}
            </select>
          ` : ''}
          <button type="button" class="avk-btn avk-btn-tonal" id="geekRefresh">${msym('refresh')}<span>${escHtml(t('common.refresh'))}</span></button>
        </div>
      </header>

      ${!currentPair ? `
        <div class="avk-empty-card">
          ${msym('terminal', 'avk-empty-ico')}
          <p>${escHtml(t('geek.noRunning'))}</p>
          <button type="button" class="avk-btn avk-btn-filled" id="geekGoAvatars">${msym('devices')}<span>${escHtml(t('nav.avatars'))}</span></button>
        </div>
        <div id="geekStandaloneFastFetch"></div>
      ` : `
        <div class="avk-tabs" role="tablist">
          ${[
            { id: 'agent', label: t('geek.tab.agent'), ico: 'smart_toy' },
            { id: 'identity', label: t('geek.tab.identity'), ico: 'fingerprint' },
            { id: 'page', label: t('geek.tab.page'), ico: 'code_blocks' },
            { id: 'proxy', label: t('geek.tab.proxy'), ico: 'dns' },
            { id: 'process', label: t('geek.tab.process'), ico: 'account_tree' },
          ].map((tb) => `
            <button type="button" role="tab" class="avk-tab ${activeSubTab === tb.id ? 'active' : ''}" aria-selected="${activeSubTab === tb.id}" data-gk-tab="${tb.id}">
              ${msym(tb.ico)}<span>${escHtml(tb.label)}</span>
            </button>
          `).join('')}
        </div>
        <div id="geekPaneHost" class="avk-geek-pane"></div>
      `}
    </div>
  `;

  container.querySelector('#geekGoAvatars')?.addEventListener('click', () => ctx.navigate('avatars'));
  container.querySelector('#geekRefresh')?.addEventListener('click', () => renderGeek(container, ctx));
  container.querySelector('#geekTargetSelect')?.addEventListener('change', (e) => {
    ctx.setGeekTarget(e.target.value);
    renderGeek(container, ctx);
  });

  if (!currentPair) {
    mountFastFetchLab(container.querySelector('#geekStandaloneFastFetch'));
    return;
  }

  const paneHost = container.querySelector('#geekPaneHost');
  container.querySelectorAll('[data-gk-tab]').forEach((btn) => {
    btn.addEventListener('click', () => {
      activeSubTab = btn.dataset.gkTab;
      container.querySelectorAll('[data-gk-tab]').forEach((b) => {
        b.classList.toggle('active', b.dataset.gkTab === activeSubTab);
        b.setAttribute('aria-selected', String(b.dataset.gkTab === activeSubTab));
      });
      renderGeekSubTab(paneHost, currentPair.av, currentPair.st, ctx);
    });
  });

  renderGeekSubTab(paneHost, currentPair.av, currentPair.st, ctx);
}

async function renderGeekSubTab(host, avatar, state, ctx) {
  if (activeSubTab === 'agent') {
    let lastDomSnap = null;
    host.innerHTML = `
      <div class="avk-agent-workbench">
        <section class="avk-panel">
          <div class="avk-panel-head">
            <p class="avk-muted">${escHtml(t('geek.clickHint'))}</p>
            <div class="avk-head-actions">
              <label class="avk-inline-check"><input type="checkbox" id="gkFullPage" /><span>${escHtml(t('geek.fullPage'))}</span></label>
              <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="gkCaptureBtn">${msym('image')}<span>${escHtml(t('geek.captureBtn'))}</span></button>
            </div>
          </div>
          <div class="avk-live-stage" id="gkLiveStage">
            <img id="gkLiveImg" class="avk-live-img" alt="Agent CDP Live View" hidden />
            <div id="gkLiveEmpty" class="avk-muted">${escHtml(t('common.loading'))}</div>
          </div>
          <div class="avk-agent-controls">
            <div class="avk-inline-form">
              <input type="text" id="gkTypeInput" placeholder="${escHtml(t('geek.typeInput'))}" />
              <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="gkSendTextBtn">${msym('text_fields')}<span>${escHtml(t('geek.sendText'))}</span></button>
            </div>
            <div class="avk-key-strip">
              <span class="avk-muted">${escHtml(t('geek.sendKey'))}:</span>
              ${['Enter', 'Tab', 'Escape', 'Backspace', 'ArrowDown', 'ArrowUp'].map((k) =>
                `<button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" data-gk-key="${k}">${k}</button>`
              ).join('')}
            </div>
          </div>
        </section>

        <section class="avk-panel">
          <div class="avk-panel-head">
            <h3 class="avk-panel-title">${msym('data_object')}<span>${escHtml(t('geek.domTitle'))}</span></h3>
            <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="gkDomCapBtn">${msym('account_tree')}<span>${escHtml(t('geek.domCaptureBtn'))}</span></button>
          </div>
          <div class="avk-stack-sm">
            <input type="text" id="gkDomFilter" placeholder="${escHtml(t('geek.domFilterPlaceholder'))}" />
            <input type="text" id="gkDomTypeText" placeholder="${escHtml(t('geek.domTypePlaceholder'))}" />
          </div>
          <div id="gkDomMeta" class="avk-muted"></div>
          <div id="gkDomList" class="avk-dom-list">
            <p class="avk-muted">${escHtml(t('geek.domEmpty'))}</p>
          </div>
        </section>
      </div>

      <!-- Wave 3/4 Page Super-Controls: Expanded agent.act / Smart Wait / Smooth Wheel Scroll / Emulate Media / Export PDF -->
      <section class="avk-panel" id="gkSuperControls">
        <div class="avk-panel-head">
          <h3 class="avk-panel-title">${msym('bolt')}<span>${escHtml(t('geek.superTitle'))}</span></h3>
          <div class="avk-check-grid">
            <label class="avk-inline-check"><input type="checkbox" id="gkActSmooth" /><span>${escHtml(t('geek.actSmooth'))}</span></label>
            <label class="avk-inline-check"><input type="checkbox" id="gkActWaitActionable" checked /><span>${escHtml(t('geek.actWaitActionable'))}</span></label>
          </div>
        </div>
        <div class="avk-subcard">
          <div class="avk-act-bar">
            <select id="gkActActionSelect" aria-label="${escHtml(t('geek.actAction'))}">
              ${AGENT_ACT_ACTIONS.map((act) => `<option value="${act}">${act}</option>`).join('')}
            </select>
            <input type="text" class="avk-mono" id="gkActTargetInput" placeholder="${escHtml(t('geek.actTargetPlaceholder'))}" />
            <input type="text" id="gkActValueInput" placeholder="${escHtml(t('geek.actValuePlaceholder'))}" />
            <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="gkActRunBtn">${msym('play_arrow')}<span>${escHtml(t('geek.actRunBtn'))}</span></button>
          </div>
        </div>

        <div class="avk-super-grid">
          <div class="avk-subcard">
            <span class="avk-field-label">${escHtml(t('geek.waitTitle'))}</span>
            <div class="avk-form-grid-2">
              <input type="text" class="avk-mono" id="gkWaitSel" placeholder="${escHtml(t('geek.waitSelector'))}" />
              <input type="text" id="gkWaitText" placeholder="${escHtml(t('geek.waitText'))}" />
              <input type="text" class="avk-mono" id="gkWaitUrl" placeholder="${escHtml(t('geek.waitUrl'))}" />
              <input type="number" id="gkWaitTimeout" min="100" max="30000" value="5000" placeholder="${escHtml(t('geek.waitTimeout'))}" />
              <select id="gkWaitUntil" aria-label="${escHtml(t('geek.waitUntil'))}">
                <option value="">${escHtml(t('geek.waitUntilNone'))}</option>
                <option value="settled">settled</option>
                <option value="networkidle">networkidle</option>
                <option value="networkalmostidle">networkalmostidle</option>
                <option value="load">load</option>
                <option value="domcontentloaded">domcontentloaded</option>
              </select>
              <input type="text" class="avk-mono" id="gkWaitScript" placeholder="${escHtml(t('geek.waitScriptPlaceholder'))}" />
            </div>
            <div class="avk-card-actions">
              <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="gkWaitRunBtn">${msym('schedule')}<span>${escHtml(t('geek.waitBtn'))}</span></button>
              <span id="gkWaitOut" class="avk-muted"></span>
            </div>
          </div>

          <div class="avk-subcard">
            <span class="avk-field-label">${escHtml(t('geek.scrollTitle'))}</span>
            <div class="avk-form-grid-3">
              <input type="text" class="avk-mono" id="gkScrollSel" placeholder="${escHtml(t('geek.scrollSelector'))}" />
              <input type="number" id="gkScrollDx" value="0" placeholder="${escHtml(t('geek.scrollDeltaX'))}" />
              <input type="number" id="gkScrollDy" value="400" placeholder="${escHtml(t('geek.scrollDeltaY'))}" />
            </div>
            <div class="avk-card-actions">
              <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" data-gk-scroll-dy="-400">${msym('arrow_upward')}<span>-400</span></button>
              <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" data-gk-scroll-dy="400">${msym('arrow_downward')}<span>+400</span></button>
              <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="gkScrollTopBtn">${escHtml(t('geek.scrollTopBtn'))}</button>
              <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="gkScrollRunBtn">${msym('swap_vert')}<span>${escHtml(t('geek.scrollBtn'))}</span></button>
              <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="gkScrollWheelBtn">${msym('swap_vert')}<span>${escHtml(t('geek.scrollWheelBtn'))}</span></button>
            </div>
          </div>

          <div class="avk-subcard">
            <span class="avk-field-label">${escHtml(t('geek.mediaTitle'))}</span>
            <div class="avk-form-grid-3">
              <select id="gkMediaScheme" aria-label="${escHtml(t('geek.mediaScheme'))}">
                <option value="">${escHtml(t('geek.mediaScheme'))}: auto</option>
                <option value="dark">dark</option>
                <option value="light">light</option>
              </select>
              <select id="gkMediaType" aria-label="${escHtml(t('geek.mediaType'))}">
                <option value="">${escHtml(t('geek.mediaType'))}: auto</option>
                <option value="screen">screen</option>
                <option value="print">print</option>
              </select>
              <select id="gkMediaMotion" aria-label="${escHtml(t('geek.mediaMotion'))}">
                <option value="">${escHtml(t('geek.mediaMotion'))}: auto</option>
                <option value="reduce">reduce</option>
                <option value="no-preference">no-preference</option>
              </select>
            </div>
            <div class="avk-card-actions">
              <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="gkMediaApplyBtn">${msym('palette')}<span>${escHtml(t('geek.mediaApplyBtn'))}</span></button>
            </div>
          </div>

          <div class="avk-subcard">
            <span class="avk-field-label">${escHtml(t('geek.pdfTitle'))}</span>
            <div class="avk-check-grid">
              <label class="avk-inline-check"><input type="checkbox" id="gkPdfLandscape" /><span>${escHtml(t('geek.pdfLandscape'))}</span></label>
              <label class="avk-inline-check"><input type="checkbox" id="gkPdfBg" checked /><span>${escHtml(t('geek.pdfBg'))}</span></label>
            </div>
            <div class="avk-card-actions">
              <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="gkPdfExportBtn">${msym('download')}<span>${escHtml(t('geek.pdfExportBtn'))}</span></button>
            </div>
          </div>
        </div>
      </section>

      <!-- Wave 4/5: AI Extraction (PageState / Markdown Content Negotiation / AXTree / Structured Data) & WebMCP -->
      <section class="avk-panel" id="gkAiExtractPanel">
        <div class="avk-panel-head">
          <h3 class="avk-panel-title">${msym('auto_awesome')}<span>${escHtml(t('geek.extractTitle'))}</span></h3>
          <div class="avk-head-actions">
            <span class="avk-chip avk-chip-subtle" id="gkPageStateBadge">● ${escHtml(t('geek.pageStateIdle'))}</span>
            <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="gkPageStateBtn">${msym('info')}<span>${escHtml(t('geek.pageStateBtn'))}</span></button>
            <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="gkMdDumpBtn">${msym('description')}<span>${escHtml(t('geek.mdDumpBtn'))}</span></button>
            <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="gkStructDataBtn">${msym('data_object')}<span>${escHtml(t('geek.structDataBtn'))}</span></button>
            <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="gkWebmcpListBtn">${msym('electrical_services')}<span>${escHtml(t('geek.webmcpListBtn'))}</span></button>
          </div>
        </div>
        <div class="avk-inline-form">
          <select id="gkMdStripMode" aria-label="${escHtml(t('geek.mdStripMode'))}">
            <option value="clutter">${escHtml(t('geek.mdStripClutter'))}</option>
            <option value="shell">${escHtml(t('geek.mdStripShell'))}</option>
            <option value="none">${escHtml(t('geek.mdStripNone'))}</option>
          </select>
          <input type="text" class="avk-mono" id="gkMdSelector" placeholder="${escHtml(t('geek.mdSelectorPlaceholder'))}" />
          <label class="avk-inline-check"><input type="checkbox" id="gkMdContentNeg" checked /><span>${escHtml(t('geek.mdContentNeg'))}</span></label>
          <label class="avk-inline-check"><input type="checkbox" id="gkMdIncludeFrames" /><span>${escHtml(t('geek.mdIncludeFrames'))}</span></label>
          <button type="button" class="avk-btn avk-btn-text avk-btn-sm" id="gkMdCopyBtn">${msym('content_copy')}<span>${escHtml(t('common.copy'))}</span></button>
        </div>
        <div id="gkExtractMeta" class="avk-chip-row"></div>
        <pre id="gkExtractOut" class="avk-code-box avk-code-compact">—</pre>
        <div id="gkWebmcpHost" class="avk-stack-sm"></div>

        <!-- Wave 5: Budgeted AXTree Semantic Tree (page.semantic_tree) -->
        <div class="avk-subcard" id="gkAxTreeCard">
          <div class="avk-panel-head">
            <span class="avk-field-label">${escHtml(t('geek.axTreeTitle'))}</span>
            <div class="avk-head-actions">
              <label class="avk-inline-check">
                <span>${escHtml(t('geek.axMaxBytes'))}</span>
                <input type="number" class="avk-inline-num" id="gkAxMaxBytes" min="512" max="262144" value="16384" />
              </label>
              <label class="avk-inline-check">
                <input type="checkbox" id="gkAxIncludeUrls" checked />
                <span>${escHtml(t('geek.axIncludeUrls'))}</span>
              </label>
              <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="gkAxTreeBtn">${msym('account_tree')}<span>${escHtml(t('geek.axTreeBtn'))}</span></button>
              <button type="button" class="avk-btn avk-btn-text avk-btn-sm" id="gkAxCopyBtn">${msym('content_copy')}<span>${escHtml(t('common.copy'))}</span></button>
            </div>
          </div>
          <div id="gkAxMeta" class="avk-chip-row"></div>
          <pre id="gkAxTreeOut" class="avk-code-box avk-code-compact">—</pre>
        </div>
      </section>

      <!-- Wave 4: Action Recorder & Token-Free Deterministic Replay (script.*) -->
      <section class="avk-panel" id="gkRecorderPanel">
        <div class="avk-panel-head">
          <h3 class="avk-panel-title">${msym('history')}<span>${escHtml(t('geek.recTitle'))}</span></h3>
          <div class="avk-head-actions">
            <span class="avk-chip avk-chip-subtle" id="gkRecStatusBadge">● ${escHtml(t('geek.recBadgeIdle'))}</span>
            <button type="button" class="avk-btn avk-btn-text avk-btn-sm" id="gkRecRefreshBtn">${msym('refresh')}<span>${escHtml(t('common.refresh'))}</span></button>
          </div>
        </div>
        <p class="avk-muted">${escHtml(t('geek.recSecretNote'))}</p>
        <div class="avk-inline-form">
          <input type="text" id="gkRecName" placeholder="${escHtml(t('geek.recNamePlaceholder'))}" />
          <input type="text" id="gkRecDesc" placeholder="${escHtml(t('geek.recDescPlaceholder'))}" />
          <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="gkRecStartBtn">${msym('play_arrow')}<span>${escHtml(t('geek.recStartBtn'))}</span></button>
          <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="gkRecStopBtn">${msym('stop')}<span>${escHtml(t('geek.recStopBtn'))}</span></button>
        </div>
        <div id="gkScriptList" class="avk-stack-sm"></div>
        <pre id="gkRecOut" class="avk-code-box avk-code-compact" hidden></pre>
      </section>
    `;

    const imgEl = host.querySelector('#gkLiveImg');
    const emptyEl = host.querySelector('#gkLiveEmpty');
    const domMetaEl = host.querySelector('#gkDomMeta');
    const domListEl = host.querySelector('#gkDomList');

    const capture = async () => {
      try {
        const full_page = host.querySelector('#gkFullPage').checked;
        const shot = await pumenCall('debug.screenshot', { id: avatar.id, format: 'png', full_page });
        const mime = shot.format === 'svg+xml' ? 'image/svg+xml' : `image/${shot.format || 'png'}`;
        imgEl.src = `data:${mime};base64,${shot.base64}`;
        imgEl.hidden = false;
        emptyEl.hidden = true;
      } catch (err) {
        emptyEl.textContent = err.message;
        emptyEl.hidden = false;
        imgEl.hidden = true;
      }
    };

    const drawDomNodes = () => {
      if (!lastDomSnap) return;
      const q = (host.querySelector('#gkDomFilter')?.value || '').trim().toLowerCase();
      const allNodes = lastDomSnap.nodes || [];
      const shown = q
        ? allNodes.filter((n) => `${n.ref_id} ${n.tag} ${n.role} ${n.text} ${n.placeholder} ${n.href}`.toLowerCase().includes(q))
        : allNodes;
      domMetaEl.textContent = `${lastDomSnap.title || lastDomSnap.url || 'Page'} · ${shown.length}/${lastDomSnap.total_interactive ?? allNodes.length}`;
      if (!shown.length) {
        domListEl.innerHTML = `<p class="avk-muted">${escHtml(t('common.noData'))}</p>`;
        return;
      }
      domListEl.innerHTML = shown.map((n) => {
        const label = n.text || n.placeholder || n.href || `<${n.tag}>`;
        return `
          <div class="avk-dom-node">
            <div class="avk-dom-node-head">
              <span class="avk-dom-ref">${escHtml(n.ref_id)}</span>
              <span class="avk-chip avk-chip-subtle">&lt;${escHtml(n.tag)}&gt;${n.role ? ` · ${escHtml(n.role)}` : ''}</span>
              <span class="avk-dom-label" title="${escHtml(label)}">${escHtml(label)}</span>
              <span class="avk-mono-badge">${Math.round(n.cx || 0)},${Math.round(n.cy || 0)}</span>
            </div>
            <div class="avk-dom-actions">
              <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" data-dom-act="click" data-dom-ref="${escHtml(n.ref_id)}">${escHtml(t('geek.domClick'))}</button>
              <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" data-dom-act="type" data-dom-ref="${escHtml(n.ref_id)}">${escHtml(t('geek.domType'))}</button>
              <button type="button" class="avk-btn avk-btn-text avk-btn-sm" data-dom-act="focus" data-dom-ref="${escHtml(n.ref_id)}">${escHtml(t('geek.domFocus'))}</button>
            </div>
          </div>
        `;
      }).join('');

      domListEl.querySelectorAll('[data-dom-act]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const action = btn.dataset.domAct;
          const target = btn.dataset.domRef;
          const text = action === 'type' ? (host.querySelector('#gkDomTypeText')?.value || '') : undefined;
          if (action === 'type' && !text) {
            showToast(t('geek.domTypePlaceholder'), 'warn');
            host.querySelector('#gkDomTypeText')?.focus();
            return;
          }
          try {
            const smooth = Boolean(host.querySelector('#gkActSmooth')?.checked);
            const wait_actionable = Boolean(host.querySelector('#gkActWaitActionable')?.checked);
            await pumenCall('agent.act', { id: avatar.id, avatar_id: avatar.id, target, action, text, smooth, wait_actionable });
            showToast(`agent.act ${action} -> ${target}`, 'success');
            await capture();
          } catch (err) {
            showToast(err.message, 'error');
          }
        });
      });

      domListEl.querySelectorAll('.avk-dom-ref').forEach((el) => {
        el.style.cursor = 'pointer';
        el.addEventListener('click', () => {
          const inp = host.querySelector('#gkActTargetInput');
          if (inp) inp.value = el.textContent.trim();
        });
      });
    };

    host.querySelector('#gkDomCapBtn')?.addEventListener('click', async () => {
      try {
        lastDomSnap = await pumenCall('agent.dom_snapshot', { id: avatar.id, max_nodes: 80 });
        drawDomNodes();
      } catch (err) {
        showToast(err.message, 'error');
      }
    });
    host.querySelector('#gkDomFilter')?.addEventListener('input', drawDomNodes);

    host.querySelector('#gkCaptureBtn')?.addEventListener('click', capture);

    imgEl.addEventListener('click', async (ev) => {
      const rect = imgEl.getBoundingClientRect();
      if (!rect.width || !rect.height) return;
      const scaleX = (imgEl.naturalWidth || rect.width) / rect.width;
      const scaleY = (imgEl.naturalHeight || rect.height) / rect.height;
      const x = Math.round((ev.clientX - rect.left) * scaleX);
      const y = Math.round((ev.clientY - rect.top) * scaleY);
      try {
        await pumenCall('agent.click', { id: avatar.id, x, y, button: 'left' });
        showToast(`CDP Click (${x}, ${y})`, 'success');
        await capture();
      } catch (err) { showToast(err.message, 'error'); }
    });

    host.querySelector('#gkSendTextBtn')?.addEventListener('click', async () => {
      const text = host.querySelector('#gkTypeInput').value;
      if (!text) return;
      try {
        await pumenCall('agent.type', { id: avatar.id, text });
        showToast(`CDP Type: ${text}`, 'success');
        await capture();
      } catch (err) { showToast(err.message, 'error'); }
    });

    host.querySelectorAll('[data-gk-key]').forEach((b) => {
      b.addEventListener('click', async () => {
        try {
          await pumenCall('agent.key', { id: avatar.id, key: b.dataset.gkKey });
          showToast(`CDP Key: ${b.dataset.gkKey}`, 'success');
          await capture();
        } catch (err) { showToast(err.message, 'error'); }
      });
    });

    // Wave 3/4 Page Super-Control handlers
    host.querySelector('#gkActRunBtn')?.addEventListener('click', async () => {
      const action = host.querySelector('#gkActActionSelect').value;
      const target = host.querySelector('#gkActTargetInput').value.trim();
      const rawVal = host.querySelector('#gkActValueInput').value;
      const smooth = Boolean(host.querySelector('#gkActSmooth')?.checked);
      const wait_actionable = Boolean(host.querySelector('#gkActWaitActionable')?.checked);
      const navActions = new Set(['back', 'forward', 'reload']);
      if (!navActions.has(action) && !target) {
        showToast(t('geek.actTargetPlaceholder'), 'warn');
        host.querySelector('#gkActTargetInput')?.focus();
        return;
      }
      const payload = { id: avatar.id, avatar_id: avatar.id, action, smooth, wait_actionable };
      if (target) payload.target = target;
      if (action === 'upload_file') {
        payload.files = rawVal.split(',').map((s) => s.trim()).filter(Boolean);
      } else if (action === 'select_option') {
        payload.value = rawVal.trim();
      } else if (action === 'fill') {
        payload.value = rawVal;
        payload.text = rawVal;
      } else if (action === 'type' || action === 'press') {
        payload.text = rawVal;
      }
      try {
        await pumenCall('agent.act', payload);
        showToast(`agent.act ${action}${target ? ` -> ${target}` : ''}`, 'success');
        await capture();
      } catch (err) { showToast(err.message, 'error'); }
    });

    host.querySelector('#gkWaitRunBtn')?.addEventListener('click', async () => {
      const selector = host.querySelector('#gkWaitSel').value.trim() || undefined;
      const text = host.querySelector('#gkWaitText').value || undefined;
      const url_contains = host.querySelector('#gkWaitUrl').value.trim() || undefined;
      const wait_until = host.querySelector('#gkWaitUntil')?.value || undefined;
      const wait_script = host.querySelector('#gkWaitScript')?.value.trim() || undefined;
      const timeout_ms = Number(host.querySelector('#gkWaitTimeout').value) || 5000;
      if (!selector && !text && !url_contains && !wait_until && !wait_script) {
        return showToast(t('geek.waitTitle'), 'warn');
      }
      const out = host.querySelector('#gkWaitOut');
      out.textContent = t('common.loading');
      try {
        const res = await pumenCall('page.wait_for', {
          avatar_id: avatar.id,
          selector,
          text,
          url_contains,
          wait_until,
          wait_script,
          timeout_ms,
        });
        out.textContent = `✓ matched (${res.elapsed_ms ?? 0}ms)`;
        showToast(`page.wait_for matched (${res.elapsed_ms ?? 0}ms)`, 'success');
      } catch (err) {
        out.textContent = `× ${err.message}`;
        showToast(err.message, 'error');
      }
    });

    const runScroll = async (params) => {
      try {
        const res = await pumenCall('page.scroll', { avatar_id: avatar.id, ...params });
        showToast(`scroll (${res.scroll_x ?? 0}, ${res.scroll_y ?? 0})`, 'success');
        await capture();
      } catch (err) { showToast(err.message, 'error'); }
    };
    host.querySelectorAll('[data-gk-scroll-dy]').forEach((btn) => {
      btn.addEventListener('click', () => runScroll({ delta_y: Number(btn.dataset.gkScrollDy) || 0 }));
    });
    host.querySelector('#gkScrollTopBtn')?.addEventListener('click', () => runScroll({ x: 0, y: 0 }));
    host.querySelector('#gkScrollRunBtn')?.addEventListener('click', () => {
      const selector = host.querySelector('#gkScrollSel').value.trim() || undefined;
      const dxRaw = host.querySelector('#gkScrollDx')?.value.trim() || '';
      const dyRaw = host.querySelector('#gkScrollDy').value.trim();
      const delta_x = dxRaw !== '' && Number(dxRaw) !== 0 ? Number(dxRaw) : undefined;
      const delta_y = dyRaw !== '' ? Number(dyRaw) : undefined;
      runScroll(selector ? { selector } : { delta_x, delta_y: Number.isFinite(delta_y) ? delta_y : 400 });
    });
    host.querySelector('#gkScrollWheelBtn')?.addEventListener('click', async () => {
      const delta_x = Number(host.querySelector('#gkScrollDx')?.value) || 0;
      const delta_y = Number(host.querySelector('#gkScrollDy')?.value) || 320;
      const smooth = Boolean(host.querySelector('#gkActSmooth')?.checked ?? true);
      try {
        const res = await pumenCall('agent.scroll_wheel', { avatar_id: avatar.id, delta_x, delta_y, smooth });
        showToast(`wheel (${res.delta_x ?? delta_x}, ${res.delta_y ?? delta_y})`, 'success');
        await capture();
      } catch (err) { showToast(err.message, 'error'); }
    });

    host.querySelector('#gkMediaApplyBtn')?.addEventListener('click', async () => {
      const color_scheme = host.querySelector('#gkMediaScheme').value || undefined;
      const media = host.querySelector('#gkMediaType').value || undefined;
      const reduced_motion = host.querySelector('#gkMediaMotion').value || undefined;
      try {
        await pumenCall('page.emulate_media', { avatar_id: avatar.id, media, color_scheme, reduced_motion });
        showToast(t('geek.mediaApplyBtn'), 'success');
        await capture();
      } catch (err) { showToast(err.message, 'error'); }
    });

    host.querySelector('#gkPdfExportBtn')?.addEventListener('click', async () => {
      const landscape = Boolean(host.querySelector('#gkPdfLandscape')?.checked);
      const print_background = Boolean(host.querySelector('#gkPdfBg')?.checked);
      try {
        const res = await pumenCall('page.pdf', { avatar_id: avatar.id, landscape, print_background });
        downloadBase64File(`${avatar.id}-page.pdf`, res.pdf_base64, 'application/pdf');
        showToast(`${t('geek.pdfExportBtn')} (${formatBytes(res.byte_len || 0)})`, 'success');
      } catch (err) { showToast(err.message, 'error'); }
    });

    // Wave 4/5: PageState, AI Extraction (Markdown Content Negotiation / AXTree / Structured Data) & WebMCP handlers
    const extractMeta = host.querySelector('#gkExtractMeta');
    const extractOut = host.querySelector('#gkExtractOut');
    const webmcpHost = host.querySelector('#gkWebmcpHost');
    const pageStateBadge = host.querySelector('#gkPageStateBadge');
    const axMeta = host.querySelector('#gkAxMeta');
    const axOut = host.querySelector('#gkAxTreeOut');

    const probePageState = async (notify = false) => {
      try {
        const st = await pumenCall('page.state', { avatar_id: avatar.id });
        const code = st?.http_status;
        const codeLabel = code != null ? `HTTP ${code}` : 'HTTP —';
        const ready = st?.ready_state || 'complete';
        const title = st?.title ? String(st.title).slice(0, 32) : '';
        const cls =
          code != null && code >= 200 && code < 300
            ? 'avk-chip-success'
            : code != null && code >= 400
              ? 'avk-chip-error'
              : code != null && code >= 300
                ? 'avk-chip-warn'
                : 'avk-chip-primary';
        if (pageStateBadge) {
          pageStateBadge.className = `avk-chip ${cls}`;
          pageStateBadge.textContent = `● ${codeLabel} · ${ready}${title ? ` · ${title}` : ''}`;
          pageStateBadge.title = `${st?.url || ''}`;
        }
        if (notify) showToast(`${codeLabel} · ${ready}`, 'success');
      } catch (err) {
        if (pageStateBadge) {
          pageStateBadge.className = 'avk-chip avk-chip-warn';
          pageStateBadge.textContent = `× ${err.message}`;
        }
        if (notify) showToast(err.message, 'error');
      }
    };

    host.querySelector('#gkPageStateBtn')?.addEventListener('click', () => probePageState(true));

    host.querySelector('#gkMdDumpBtn')?.addEventListener('click', async () => {
      const strip_mode = host.querySelector('#gkMdStripMode').value || 'clutter';
      const selector = host.querySelector('#gkMdSelector').value.trim() || undefined;
      const include_frames = Boolean(host.querySelector('#gkMdIncludeFrames')?.checked);
      const prefer_content_negotiation = Boolean(host.querySelector('#gkMdContentNeg')?.checked);
      extractOut.textContent = t('common.loading');
      try {
        const res = await pumenCall('page.markdown', {
          avatar_id: avatar.id,
          strip_mode,
          selector,
          include_frames,
          prefer_content_negotiation,
        });
        extractMeta.innerHTML = [
          `<span class="avk-chip avk-chip-primary">strip: ${escHtml(res.strip_mode || strip_mode)}</span>`,
          res.source ? `<span class="avk-chip avk-chip-success">source: ${escHtml(res.source)}</span>` : '',
          `<span class="avk-chip avk-chip-subtle">${escHtml(formatBytes(res.byte_len || (res.markdown || '').length))}</span>`,
          res.truncated ? `<span class="avk-chip avk-chip-warn">truncated</span>` : '',
          res.alternate_markdown_url ? `<span class="avk-chip avk-chip-subtle">alt: ${escHtml(res.alternate_markdown_url)}</span>` : '',
        ].join('');
        extractOut.textContent = res.markdown || '';
        showToast(t('geek.mdDumpBtn'), 'success');
      } catch (err) {
        extractOut.textContent = `Error: ${err.message}`;
        showToast(err.message, 'error');
      }
    });

    host.querySelector('#gkAxTreeBtn')?.addEventListener('click', async () => {
      const max_bytes = Math.max(512, Math.min(262144, Number(host.querySelector('#gkAxMaxBytes')?.value) || 16384));
      const include_urls = Boolean(host.querySelector('#gkAxIncludeUrls')?.checked);
      axOut.textContent = t('common.loading');
      try {
        const res = await pumenCall('page.semantic_tree', {
          avatar_id: avatar.id,
          max_bytes,
          include_urls,
        });
        const statusCode = res.http_status;
        axMeta.innerHTML = [
          statusCode != null ? `<span class="avk-chip ${statusCode >= 200 && statusCode < 300 ? 'avk-chip-success' : statusCode >= 400 ? 'avk-chip-error' : 'avk-chip-warn'}">HTTP ${statusCode}</span>` : '',
          `<span class="avk-chip avk-chip-primary">${escHtml(t('geek.axMetaSummary', { nodes: res.node_count ?? 0, interactive: res.interactive_count ?? 0, dropped: res.dropped_nodes ?? 0 }))}</span>`,
          `<span class="avk-chip avk-chip-subtle">${escHtml(formatBytes(res.byte_len || (res.tree || '').length))}</span>`,
          res.truncated ? `<span class="avk-chip avk-chip-warn">truncated</span>` : '',
        ].join('');
        axOut.textContent = res.tree || '';
        showToast(t('geek.axTreeBtn'), 'success');
      } catch (err) {
        axMeta.innerHTML = '';
        axOut.textContent = `Error: ${err.message}`;
        showToast(err.message, 'error');
      }
    });

    host.querySelector('#gkAxCopyBtn')?.addEventListener('click', () => {
      const txt = axOut?.textContent || '';
      if (!txt || txt === '—') return;
      copyText(txt, t('common.copied'));
    });

    host.querySelector('#gkMdCopyBtn')?.addEventListener('click', () => {
      const txt = extractOut?.textContent || '';
      if (!txt || txt === '—') return;
      copyText(txt, t('common.copied'));
    });

    host.querySelector('#gkStructDataBtn')?.addEventListener('click', async () => {
      extractOut.textContent = t('common.loading');
      try {
        const res = await pumenCall('page.structured_data', { avatar_id: avatar.id });
        const ldCount = (res.json_ld || []).length;
        const ogCount = Object.keys(res.open_graph || {}).length;
        const twCount = Object.keys(res.twitter_card || {}).length;
        extractMeta.innerHTML = `
          <span class="avk-chip avk-chip-primary">JSON-LD: ${ldCount}</span>
          <span class="avk-chip avk-chip-subtle">OG: ${ogCount}</span>
          <span class="avk-chip avk-chip-subtle">Twitter: ${twCount}</span>
          <span class="avk-chip avk-chip-subtle">Lang: ${escHtml(res.lang || '—')}</span>
        `;
        extractOut.textContent = JSON.stringify(res, null, 2);
        showToast(t('geek.structDataBtn'), 'success');
      } catch (err) {
        extractOut.textContent = `Error: ${err.message}`;
        showToast(err.message, 'error');
      }
    });

    host.querySelector('#gkWebmcpListBtn')?.addEventListener('click', async () => {
      webmcpHost.innerHTML = `<p class="avk-muted">${escHtml(t('common.loading'))}</p>`;
      try {
        const res = await pumenCall('page.webmcp_list', { avatar_id: avatar.id });
        if (!res?.supported) {
          webmcpHost.innerHTML = `<p class="avk-muted">${escHtml(t('geek.webmcpUnsupported'))}</p>`;
          return;
        }
        const tools = res.tools || [];
        if (!tools.length) {
          webmcpHost.innerHTML = `<p class="avk-muted">${escHtml(t('geek.webmcpNoTools'))}</p>`;
          return;
        }
        webmcpHost.innerHTML = tools.map((tool) => `
          <div class="avk-gateway-row">
            <div class="avk-gateway-info">
              <strong class="avk-mono">${escHtml(tool.name)}</strong>
              <span class="avk-muted">${escHtml(tool.description || '—')}</span>
            </div>
            <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" data-webmcp-call="${escHtml(tool.name)}">${msym('play_arrow')}<span>${escHtml(t('geek.webmcpCallBtn'))}</span></button>
          </div>
        `).join('');
        webmcpHost.querySelectorAll('[data-webmcp-call]').forEach((btn) => {
          btn.addEventListener('click', async () => {
            const toolName = btn.dataset.webmcpCall;
            try {
              const callRes = await pumenCall('page.webmcp_call', { avatar_id: avatar.id, tool_name: toolName, arguments: {} });
              extractOut.textContent = JSON.stringify(callRes, null, 2);
              showToast(`WebMCP ${toolName}`, 'success');
            } catch (err) { showToast(err.message, 'error'); }
          });
        });
      } catch (err) {
        webmcpHost.innerHTML = `<p class="avk-warn-text">${escHtml(err.message)}</p>`;
      }
    });

    // Wave 4: Action Recorder & Token-Free Replay (script.*)
    const recBadge = host.querySelector('#gkRecStatusBadge');
    const scriptListHost = host.querySelector('#gkScriptList');
    const recOutEl = host.querySelector('#gkRecOut');

    const updateRecBadge = (isRec, name, steps) => {
      if (!recBadge) return;
      recBadge.className = `avk-chip ${isRec ? 'avk-chip-error' : 'avk-chip-subtle'}`;
      recBadge.textContent = isRec
        ? `● ${t('geek.recBadgeRecording')}${name ? ` · ${name}` : ''}${steps != null ? ` (${steps})` : ''}`
        : `● ${t('geek.recBadgeIdle')}`;
    };

    const loadScripts = async () => {
      try {
        const res = await pumenCall('script.list', {});
        const scripts = Array.isArray(res) ? res : (res?.scripts || []);
        updateRecBadge(Boolean(res?.recording), res?.recording_name, res?.recording_steps);
        if (!scripts.length) {
          scriptListHost.innerHTML = `<p class="avk-muted">${escHtml(t('geek.recEmpty'))}</p>`;
          return;
        }
        scriptListHost.innerHTML = scripts.map((sc) => {
          const stepCount = Array.isArray(sc.steps) ? sc.steps.length : (sc.step_count || 0);
          const ro = Boolean(sc.read_only_safe);
          return `
            <div class="avk-script-item" data-script-id="${escHtml(sc.id)}">
              <div class="avk-panel-head">
                <div class="avk-chip-row">
                  <strong>${escHtml(sc.name || sc.id)}</strong>
                  <span class="avk-chip avk-chip-subtle">${escHtml(t('geek.recStepsCount', { count: stepCount }))}</span>
                  <span class="avk-chip ${ro ? 'avk-chip-success' : 'avk-chip-warn'}">${escHtml(ro ? t('geek.recReadOnlySafe') : t('geek.recMutating'))}</span>
                </div>
                <div class="avk-head-actions">
                  <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" data-scr-run="${escHtml(sc.id)}">${msym('play_arrow')}<span>${escHtml(t('geek.recReplayBtn'))}</span></button>
                  <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" data-scr-dry="${escHtml(sc.id)}">${msym('visibility')}<span>${escHtml(t('geek.recDryRunBtn'))}</span></button>
                  <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" data-scr-exp-js="${escHtml(sc.id)}">${escHtml(t('geek.recExportJs'))}</button>
                  <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" data-scr-exp-py="${escHtml(sc.id)}">${escHtml(t('geek.recExportPy'))}</button>
                  <button type="button" class="avk-btn avk-btn-text avk-btn-danger-text avk-btn-sm" data-scr-del="${escHtml(sc.id)}" title="${escHtml(t('common.delete'))}">${msym('delete')}</button>
                </div>
              </div>
              ${sc.description ? `<div class="avk-muted">${escHtml(sc.description)}</div>` : ''}
            </div>
          `;
        }).join('');

        scriptListHost.querySelectorAll('[data-scr-run]').forEach((btn) => {
          btn.addEventListener('click', async () => {
            try {
              const runRes = await pumenCall('script.run', { id: btn.dataset.scrRun, avatar_id: avatar.id, read_only: false });
              recOutEl.hidden = false;
              recOutEl.textContent = JSON.stringify(runRes, null, 2);
              showToast(`${t('geek.recReplayBtn')} ✓`, 'success');
            } catch (err) { showToast(err.message, 'error'); }
          });
        });
        scriptListHost.querySelectorAll('[data-scr-dry]').forEach((btn) => {
          btn.addEventListener('click', async () => {
            try {
              const runRes = await pumenCall('script.run', { id: btn.dataset.scrDry, avatar_id: avatar.id, read_only: true });
              recOutEl.hidden = false;
              recOutEl.textContent = JSON.stringify(runRes, null, 2);
              showToast(`${t('geek.recDryRunBtn')} ✓`, 'success');
            } catch (err) { showToast(err.message, 'error'); }
          });
        });
        const handleExport = async (id, format) => {
          try {
            const expRes = await pumenCall('script.export', { id, format });
            const code = typeof expRes === 'string' ? expRes : (expRes?.code || expRes?.script || expRes?.content || JSON.stringify(expRes, null, 2));
            recOutEl.hidden = false;
            recOutEl.textContent = code;
            const filename = expRes?.filename || `${id}.${format === 'python' ? 'py' : 'mjs'}`;
            downloadFile(filename, code, 'text/plain;charset=utf-8');
            showToast(`${format === 'python' ? t('geek.recExportPy') : t('geek.recExportJs')} (${filename})`, 'success');
          } catch (err) { showToast(err.message, 'error'); }
        };
        scriptListHost.querySelectorAll('[data-scr-exp-js]').forEach((btn) => {
          btn.addEventListener('click', () => handleExport(btn.dataset.scrExpJs, 'js'));
        });
        scriptListHost.querySelectorAll('[data-scr-exp-py]').forEach((btn) => {
          btn.addEventListener('click', () => handleExport(btn.dataset.scrExpPy, 'python'));
        });
        scriptListHost.querySelectorAll('[data-scr-del]').forEach((btn) => {
          btn.addEventListener('click', async () => {
            try {
              await pumenCall('script.delete', { id: btn.dataset.scrDel });
              showToast(t('common.delete'), 'success');
              await loadScripts();
            } catch (err) { showToast(err.message, 'error'); }
          });
        });
      } catch (err) {
        scriptListHost.innerHTML = `<p class="avk-warn-text">${escHtml(err.message)}</p>`;
      }
    };

    host.querySelector('#gkRecStartBtn')?.addEventListener('click', async () => {
      const name = host.querySelector('#gkRecName').value.trim() || undefined;
      const description = host.querySelector('#gkRecDesc').value.trim() || undefined;
      try {
        const res = await pumenCall('script.record_start', { avatar_id: avatar.id, name, description });
        updateRecBadge(true, res?.name || name, res?.step_count ?? 0);
        showToast(t('geek.recStartBtn'), 'success');
      } catch (err) { showToast(err.message, 'error'); }
    });
    host.querySelector('#gkRecStopBtn')?.addEventListener('click', async () => {
      const name = host.querySelector('#gkRecName').value.trim() || undefined;
      const description = host.querySelector('#gkRecDesc').value.trim() || undefined;
      try {
        const res = await pumenCall('script.record_stop', { save: true, name, description });
        updateRecBadge(false);
        recOutEl.hidden = false;
        recOutEl.textContent = JSON.stringify(res, null, 2);
        showToast(t('geek.recStopBtn'), 'success');
        await loadScripts();
      } catch (err) { showToast(err.message, 'error'); }
    });
    host.querySelector('#gkRecRefreshBtn')?.addEventListener('click', loadScripts);

    capture();
    probePageState(false);
    loadScripts();
    return;
  }

  if (activeSubTab === 'identity') {
    host.innerHTML = `
      <section class="avk-panel">
        <div class="avk-panel-head">
          <div>
            <h3 class="avk-panel-title">${msym('fingerprint')}<span>${escHtml(t('geek.idVerifyTitle'))}</span></h3>
            <p class="avk-section-desc">${escHtml(t('geek.idVerifyDesc'))}</p>
          </div>
          <button type="button" class="avk-btn avk-btn-filled" id="gkRunVerifyBtn">${msym('check_circle')}<span>${escHtml(t('geek.idVerifyRun'))}</span></button>
        </div>
        <div id="gkVerifySummary"></div>
        <div id="gkVerifyTableHost"></div>
      </section>
    `;

    const summaryEl = host.querySelector('#gkVerifySummary');
    const tableHost = host.querySelector('#gkVerifyTableHost');

    const runVerify = async () => {
      summaryEl.innerHTML = `<p class="avk-muted">${escHtml(t('common.loading'))}</p>`;
      try {
        const rep = await pumenCall('identity.verify', { id: avatar.id });
        const items = rep?.items || [];
        const passed = rep?.passed ?? items.filter((x) => x.status === 'PASS').length;
        const diff = rep?.diff ?? items.filter((x) => x.status === 'DIFF').length;
        const skipped = rep?.skipped ?? items.filter((x) => x.status === 'SKIP').length;
        summaryEl.innerHTML = `
          <div class="avk-callout avk-status-card" data-tone="${diff === 0 ? 'success' : 'warn'}">
            ${msym(diff === 0 ? 'check_circle' : 'warning')}
            <div>
              <strong>${escHtml(t('geek.idVerifySummary', { passed, diff, skipped }))}</strong>
              ${rep?.checked_at ? `<span class="avk-muted"> · ${escHtml(shortTime(rep.checked_at))}</span>` : ''}
            </div>
          </div>
        `;
        tableHost.innerHTML = `
          <div class="avk-table-wrap">
            <table class="avk-table">
              <thead>
                <tr>
                  <th>${escHtml(t('geek.idVerifyColField'))}</th>
                  <th>${escHtml(t('geek.idVerifyColStatus'))}</th>
                  <th>${escHtml(t('geek.idVerifyColExpected'))}</th>
                  <th>${escHtml(t('geek.idVerifyColActual'))}</th>
                </tr>
              </thead>
              <tbody>
                ${items.length ? items.map((it) => {
                  const st = String(it.status || 'SKIP').toUpperCase();
                  const cls = st === 'PASS' ? 'avk-chip-success' : st === 'DIFF' ? 'avk-chip-error' : 'avk-chip-neutral';
                  const mark = st === 'PASS' ? '✓ ' : st === 'DIFF' ? '× ' : '● ';
                  return `
                    <tr>
                      <td class="avk-mono"><strong>${escHtml(it.field)}</strong></td>
                      <td><span class="avk-chip ${cls}">${mark}${escHtml(st)}</span></td>
                      <td class="avk-mono avk-verify-val">${escHtml(it.expected ?? '—')}</td>
                      <td class="avk-mono avk-verify-val">${escHtml(it.actual ?? '—')}${it.detail ? `<div class="avk-muted">${escHtml(it.detail)}</div>` : ''}</td>
                    </tr>
                  `;
                }).join('') : `<tr><td colspan="4" class="avk-muted">${escHtml(t('common.noData'))}</td></tr>`}
              </tbody>
            </table>
          </div>
        `;
      } catch (err) {
        summaryEl.innerHTML = `<div class="avk-callout avk-status-card" data-tone="error">${msym('warning')}<span>${escHtml(err.message)}</span></div>`;
        tableHost.innerHTML = '';
      }
    };

    host.querySelector('#gkRunVerifyBtn')?.addEventListener('click', runVerify);
    runVerify();
    return;
  }

  if (activeSubTab === 'page') {
    host.innerHTML = `
      <div class="avk-split-grid">
        <section class="avk-panel">
          <h3 class="avk-panel-title">${msym('web')}<span>${escHtml(t('geek.replaceHtmlTitle'))}</span></h3>
          <textarea id="gkHtmlInput" rows="8" class="avk-mono">&lt;!DOCTYPE html&gt;
&lt;html&gt;&lt;head&gt;&lt;title&gt;Avalokite Live Override&lt;/title&gt;&lt;/head&gt;
&lt;body style="font-family:system-ui;padding:32px;background:#161b15;color:#e6ece4"&gt;
  &lt;h1&gt;Replaced by Avalokite CDP&lt;/h1&gt;
&lt;/body&gt;&lt;/html&gt;</textarea>
          <div class="avk-card-actions">
            <button type="button" class="avk-btn avk-btn-filled" id="gkReplaceBtn">${msym('code')}<span>${escHtml(t('geek.replaceHtmlBtn'))}</span></button>
          </div>
        </section>

        <section class="avk-panel">
          <h3 class="avk-panel-title">${msym('code_blocks')}<span>${escHtml(t('geek.jsEvalTitle'))}</span></h3>
          <textarea id="gkJsExpr" rows="3" class="avk-mono">({ title: document.title, ua: navigator.userAgent, hw: navigator.hardwareConcurrency })</textarea>
          <div class="avk-card-actions">
            <button type="button" class="avk-btn avk-btn-filled" id="gkJsRun">${msym('play_arrow')}<span>${escHtml(t('geek.jsEvalRun'))}</span></button>
          </div>
          <pre id="gkJsOut" class="avk-code-box">—</pre>

          <h3 class="avk-subhead">${msym('terminal')}<span>${escHtml(t('geek.cdpRawTitle'))}</span></h3>
          <div class="avk-form-grid-2">
            <input type="text" class="avk-mono" id="gkCdpMethod" value="Page.getNavigationHistory" placeholder="${escHtml(t('geek.cdpMethod'))}" />
            <input type="text" class="avk-mono" id="gkCdpParams" value="{}" placeholder="${escHtml(t('geek.cdpParams'))}" />
          </div>
          <div class="avk-card-actions">
            <button type="button" class="avk-btn avk-btn-tonal" id="gkCdpRun">${msym('bolt')}<span>${escHtml(t('geek.cdpRun'))}</span></button>
          </div>
          <pre id="gkCdpOut" class="avk-code-box">—</pre>
        </section>
      </div>

      <!-- Wave 5: Pure-Rust Zero-Render Fast Fetch Lab (works with 0 running browsers) -->
      <div id="gkFastFetchHost"></div>

      <!-- Wave 4/5 Page Tools: In-Page DevTools, Forensic Mirror, Time-Freeze Pump, Dialog Handler, Visual Pixel Diff, WebDriver BiDi -->
      <section class="avk-panel" id="gkPageToolsPanel">
        <div class="avk-super-grid">
          <div class="avk-subcard" id="gkInpageCard">
            <span class="avk-field-label">${escHtml(t('geek.inpageTitle'))}</span>
            <p class="avk-muted">${escHtml(t('geek.inpageNote'))}</p>
            <label class="avk-inline-check">
              <input type="checkbox" id="gkInpagePersist" ${avatar.extensions?.inpage_devtools ? 'checked' : ''} />
              <span>${escHtml(t('geek.inpagePersist'))}</span>
            </label>
            <div class="avk-card-actions">
              <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="gkInpageToggleBtn">${msym('visibility')}<span>${escHtml(t('geek.inpageToggleBtn'))}</span></button>
              <span id="gkInpageStatus" class="avk-muted"></span>
            </div>
          </div>

          <div class="avk-subcard" id="gkMirrorCard">
            <span class="avk-field-label">${escHtml(t('geek.mirrorTitle'))}</span>
            <div class="avk-form-grid-2">
              <input type="text" class="avk-mono" id="gkMirrorOutDir" placeholder="${escHtml(t('geek.mirrorOutDirPlaceholder'))}" />
              <input type="number" id="gkMirrorMaxAssets" min="1" max="500" value="64" placeholder="${escHtml(t('geek.mirrorMaxAssets'))}" />
            </div>
            <div class="avk-card-actions">
              <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="gkMirrorRunBtn">${msym('download')}<span>${escHtml(t('geek.mirrorRunBtn'))}</span></button>
            </div>
            <div id="gkMirrorOut" class="avk-stack-sm"></div>
          </div>

          <div class="avk-subcard" id="gkPumpCard">
            <span class="avk-field-label">${escHtml(t('geek.pumpTitle'))}</span>
            <div class="avk-form-grid-3">
              <input type="number" id="gkPumpDt" min="1" max="60000" value="16" placeholder="${escHtml(t('geek.pumpDtMs'))}" />
              <input type="number" id="gkPumpFrames" min="1" max="1000" value="60" placeholder="${escHtml(t('geek.pumpFrames'))}" />
              <input type="number" id="gkPumpReseed" placeholder="${escHtml(t('geek.pumpReseed'))}" />
            </div>
            <div class="avk-card-actions">
              <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="gkPumpRunBtn">${msym('schedule')}<span>${escHtml(t('geek.pumpRunBtn'))}</span></button>
              <span id="gkPumpOut" class="avk-muted"></span>
            </div>
          </div>

          <div class="avk-subcard" id="gkDialogCard">
            <span class="avk-field-label">${escHtml(t('geek.dialogTitle'))}</span>
            <input type="text" id="gkDialogPrompt" placeholder="${escHtml(t('geek.dialogPromptPlaceholder'))}" />
            <label class="avk-inline-check">
              <input type="checkbox" id="gkDialogArm" />
              <span>${escHtml(t('geek.dialogArmUpcoming'))}</span>
            </label>
            <div class="avk-card-actions">
              <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="gkDialogAcceptBtn">${msym('check')}<span>${escHtml(t('geek.dialogAcceptBtn'))}</span></button>
              <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="gkDialogDismissBtn">${msym('close')}<span>${escHtml(t('geek.dialogDismissBtn'))}</span></button>
              <span id="gkDialogOut" class="avk-muted"></span>
            </div>
          </div>

          <div class="avk-subcard avk-span-full" id="gkVisualDiffCard">
            <div class="avk-panel-head">
              <span class="avk-field-label">${escHtml(t('geek.vdiffTitle'))}</span>
              <div class="avk-chip-row">
                <span class="avk-chip avk-chip-subtle" id="gkDiffStatusA">A: ${escHtml(t('geek.vdiffNotCaptured'))}</span>
                <span class="avk-chip avk-chip-subtle" id="gkDiffStatusB">B: ${escHtml(t('geek.vdiffNotCaptured'))}</span>
              </div>
            </div>
            <div class="avk-card-actions">
              <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="gkDiffCapA">${msym('image')}<span>${escHtml(t('geek.vdiffCapA'))}</span></button>
              <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="gkDiffCapB">${msym('image')}<span>${escHtml(t('geek.vdiffCapB'))}</span></button>
              <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="gkDiffCompareBtn">${msym('grid_on')}<span>${escHtml(t('geek.vdiffCompareBtn'))}</span></button>
            </div>
            <div id="gkDiffOut" class="avk-stack-sm"></div>
          </div>

          <!-- Wave 5: WebDriver BiDi (Firefox) Status & Raw RPC -->
          <div class="avk-subcard avk-span-full" id="gkBidiCard">
            <div class="avk-panel-head">
              <span class="avk-field-label">${escHtml(t('geek.bidiTitle'))}</span>
              <div class="avk-head-actions">
                <span class="avk-chip avk-chip-subtle" id="gkBidiBadge">● ${escHtml(avatar.kernel?.kind || 'chromium')}</span>
                <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="gkBidiStatusBtn">${msym('info')}<span>${escHtml(t('geek.bidiStatusBtn'))}</span></button>
              </div>
            </div>
            <div id="gkBidiMeta" class="avk-chip-row"></div>
            <div class="avk-form-grid-2">
              <input type="text" class="avk-mono" id="gkBidiMethod" value="session.status" placeholder="${escHtml(t('geek.bidiMethodPlaceholder'))}" />
              <input type="text" class="avk-mono" id="gkBidiParams" value="{}" placeholder="${escHtml(t('geek.bidiParamsPlaceholder'))}" />
            </div>
            <div class="avk-card-actions">
              <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="gkBidiRunBtn">${msym('bolt')}<span>${escHtml(t('geek.bidiRunBtn'))}</span></button>
            </div>
            <pre id="gkBidiOut" class="avk-code-box avk-code-compact">—</pre>
          </div>
        </div>
      </section>
    `;

    let diffFrameA = '';
    let diffFrameB = '';

    mountFastFetchLab(host.querySelector('#gkFastFetchHost'));

    const bidiBadgeEl = host.querySelector('#gkBidiBadge');
    const bidiMetaEl = host.querySelector('#gkBidiMeta');
    const bidiOutEl = host.querySelector('#gkBidiOut');
    host.querySelector('#gkBidiStatusBtn')?.addEventListener('click', async () => {
      try {
        const res = await pumenCall('bidi.status', { avatar_id: avatar.id });
        const connected = Boolean(res?.connected || res?.available);
        if (bidiBadgeEl) {
          bidiBadgeEl.className = `avk-chip ${connected ? 'avk-chip-success' : 'avk-chip-subtle'}`;
          bidiBadgeEl.textContent = connected
            ? `✓ ${t('geek.bidiConnected')}`
            : `● ${t('geek.bidiUnavailable')}`;
        }
        if (bidiMetaEl) {
          bidiMetaEl.innerHTML = [
            `<span class="avk-mono-badge">protocol: ${escHtml(res?.protocol || (connected ? 'webdriver_bidi' : 'cdp'))}</span>`,
            res?.endpoint ? `<span class="avk-mono-badge">${escHtml(res.endpoint)}</span>` : '',
            res?.browser_name ? `<span class="avk-chip avk-chip-subtle">${escHtml(res.browser_name)}${res?.browser_version ? ` ${escHtml(res.browser_version)}` : ''}</span>` : '',
            res?.note ? `<span class="avk-muted">${escHtml(res.note)}</span>` : '',
          ].join('');
        }
        if (bidiOutEl) bidiOutEl.textContent = JSON.stringify(res, null, 2);
        showToast(t('geek.bidiStatusBtn'), 'success');
      } catch (err) {
        if (bidiOutEl) bidiOutEl.textContent = `Error: ${err.message}`;
        showToast(err.message, 'error');
      }
    });
    host.querySelector('#gkBidiRunBtn')?.addEventListener('click', async () => {
      try {
        const method = (host.querySelector('#gkBidiMethod')?.value || '').trim();
        if (!method) return showToast(t('geek.bidiMethodPlaceholder'), 'warn');
        const params = JSON.parse(host.querySelector('#gkBidiParams')?.value || '{}');
        const res = await pumenCall('bidi.raw', { avatar_id: avatar.id, method, params });
        if (bidiOutEl) bidiOutEl.textContent = JSON.stringify(res, null, 2);
        showToast(`bidi.raw: ${method}`, 'success');
      } catch (err) {
        if (bidiOutEl) bidiOutEl.textContent = `Error: ${err.message}`;
        showToast(err.message, 'error');
      }
    });

    host.querySelector('#gkReplaceBtn')?.addEventListener('click', async () => {
      try {
        await pumenCall('debug.replace_page', { id: avatar.id, html: host.querySelector('#gkHtmlInput').value });
        showToast(t('geek.replaceHtmlBtn'), 'success');
      } catch (err) { showToast(err.message, 'error'); }
    });
    host.querySelector('#gkJsRun')?.addEventListener('click', async () => {
      try {
        const res = await pumenCall('debug.eval', { id: avatar.id, expression: host.querySelector('#gkJsExpr').value });
        host.querySelector('#gkJsOut').textContent = JSON.stringify(res, null, 2);
      } catch (err) { host.querySelector('#gkJsOut').textContent = `Error: ${err.message}`; }
    });
    host.querySelector('#gkCdpRun')?.addEventListener('click', async () => {
      try {
        const method = host.querySelector('#gkCdpMethod').value.trim();
        const params = JSON.parse(host.querySelector('#gkCdpParams').value || '{}');
        const res = await pumenCall('debug.cdp_raw', { id: avatar.id, method, params });
        host.querySelector('#gkCdpOut').textContent = JSON.stringify(res, null, 2);
      } catch (err) { host.querySelector('#gkCdpOut').textContent = `Error: ${err.message}`; }
    });

    host.querySelector('#gkInpageToggleBtn')?.addEventListener('click', async () => {
      const persist = Boolean(host.querySelector('#gkInpagePersist')?.checked);
      const statusEl = host.querySelector('#gkInpageStatus');
      try {
        const res = await pumenCall('debug.toggle_inpage_devtools', { avatar_id: avatar.id, persist });
        const on = Boolean(res?.enabled);
        if (persist) {
          if (!avatar.extensions) avatar.extensions = { extension_dirs: [], preload_scripts: [], inpage_devtools: false };
          avatar.extensions.inpage_devtools = on;
        }
        statusEl.textContent = `${on ? '✓ ON' : '● OFF'}${res?.transport ? ` (${res.transport})` : ''}`;
        showToast(`In-Page DevTools: ${on ? 'ON' : 'OFF'}`, 'success');
      } catch (err) {
        statusEl.textContent = `× ${err.message}`;
        showToast(err.message, 'error');
      }
    });

    host.querySelector('#gkMirrorRunBtn')?.addEventListener('click', async () => {
      const out_dir = host.querySelector('#gkMirrorOutDir').value.trim() || undefined;
      const max_assets = Math.max(1, Math.min(500, Number(host.querySelector('#gkMirrorMaxAssets').value) || 64));
      const outEl = host.querySelector('#gkMirrorOut');
      outEl.innerHTML = `<p class="avk-muted">${escHtml(t('common.loading'))}</p>`;
      try {
        const res = await pumenCall('page.mirror_capture', { avatar_id: avatar.id, out_dir, max_assets });
        const assets = res.assets || [];
        const susp = res.suspicious_count ?? assets.filter((a) => a.magic_ok === false).length;
        outEl.innerHTML = `
          <div class="avk-chip-row">
            <span class="avk-chip avk-chip-primary">${escHtml(t('geek.mirrorSummary', { count: res.asset_count ?? assets.length, bytes: formatBytes(res.total_bytes || 0), suspicious: susp }))}</span>
            <span class="avk-chip ${susp > 0 ? 'avk-chip-warn' : 'avk-chip-success'}">${escHtml(susp > 0 ? t('geek.mirrorAuthWarn', { count: susp }) : t('geek.mirrorAuthClean'))}</span>
          </div>
          ${res.out_dir ? `<div class="avk-path-line avk-mono" title="${escHtml(res.out_dir)}">${escHtml(res.out_dir)}</div>` : ''}
          ${assets.length ? `<pre class="avk-code-box avk-code-compact">${escHtml(assets.slice(0, 6).map((a) => `${a.magic_ok === false ? '×' : '✓'} ${a.local_path || a.url} (${formatBytes(a.size_bytes || 0)}) sha256:${String(a.sha256 || '').slice(0, 12)}`).join('\n'))}</pre>` : ''}
        `;
        showToast(t('geek.mirrorRunBtn'), 'success');
      } catch (err) {
        outEl.innerHTML = `<p class="avk-warn-text">${escHtml(err.message)}</p>`;
        showToast(err.message, 'error');
      }
    });

    host.querySelector('#gkPumpRunBtn')?.addEventListener('click', async () => {
      const dt_ms = Math.max(1, Number(host.querySelector('#gkPumpDt').value) || 16);
      const frames = Math.max(1, Math.min(1000, Number(host.querySelector('#gkPumpFrames').value) || 60));
      const reseedRaw = host.querySelector('#gkPumpReseed').value.trim();
      const reseed = reseedRaw !== '' ? Number(reseedRaw) : undefined;
      const outEl = host.querySelector('#gkPumpOut');
      try {
        const res = await pumenCall('page.time_pump', { avatar_id: avatar.id, dt_ms, frames, reseed });
        outEl.textContent = `✓ +${res.framesPumped ?? frames}f · epoch=${res.epochMs ?? '—'} · rAF=${res.callbacksRun ?? 0}`;
        showToast(t('geek.pumpRunBtn'), 'success');
      } catch (err) {
        outEl.textContent = `× ${err.message}`;
        showToast(err.message, 'error');
      }
    });

    const sendDialog = async (accept) => {
      const prompt_text = host.querySelector('#gkDialogPrompt').value || undefined;
      const arm_upcoming = Boolean(host.querySelector('#gkDialogArm')?.checked);
      const outEl = host.querySelector('#gkDialogOut');
      try {
        const res = await pumenCall('page.handle_dialog', { avatar_id: avatar.id, accept, prompt_text, arm_upcoming });
        outEl.textContent = `✓ ${accept ? 'accepted' : 'dismissed'}${res?.armed_upcoming ? ' + armed' : ''}`;
        showToast(`page.handle_dialog (${accept ? 'accept' : 'dismiss'})`, 'success');
      } catch (err) {
        outEl.textContent = `× ${err.message}`;
        showToast(err.message, 'error');
      }
    };
    host.querySelector('#gkDialogAcceptBtn')?.addEventListener('click', () => sendDialog(true));
    host.querySelector('#gkDialogDismissBtn')?.addEventListener('click', () => sendDialog(false));

    host.querySelector('#gkDiffCapA')?.addEventListener('click', async () => {
      try {
        const shot = await pumenCall('debug.screenshot', { id: avatar.id, format: 'png', full_page: false });
        diffFrameA = shot.base64 || '';
        const el = host.querySelector('#gkDiffStatusA');
        el.className = 'avk-chip avk-chip-success';
        el.textContent = `A: ${t('geek.vdiffCaptured', { fmt: shot.format || 'png' })}`;
        showToast(t('geek.vdiffCapA'), 'success');
      } catch (err) { showToast(err.message, 'error'); }
    });
    host.querySelector('#gkDiffCapB')?.addEventListener('click', async () => {
      try {
        const shot = await pumenCall('debug.screenshot', { id: avatar.id, format: 'png', full_page: false });
        diffFrameB = shot.base64 || '';
        const el = host.querySelector('#gkDiffStatusB');
        el.className = 'avk-chip avk-chip-success';
        el.textContent = `B: ${t('geek.vdiffCaptured', { fmt: shot.format || 'png' })}`;
        showToast(t('geek.vdiffCapB'), 'success');
      } catch (err) { showToast(err.message, 'error'); }
    });
    host.querySelector('#gkDiffCompareBtn')?.addEventListener('click', async () => {
      if (!diffFrameA || !diffFrameB) {
        showToast(`${t('geek.vdiffCapA')} & ${t('geek.vdiffCapB')}`, 'warn');
        return;
      }
      const outEl = host.querySelector('#gkDiffOut');
      outEl.innerHTML = `<p class="avk-muted">${escHtml(t('common.loading'))}</p>`;
      try {
        const rep = await pumenCall('snapshot.visual_diff', {
          avatar_id: avatar.id,
          image_a_base64: diffFrameA,
          image_b_base64: diffFrameB,
        });
        const blankWarn = rep.blank_frame_a || rep.blank_frame_b;
        const hotspots = rep.top_hotspots || [];
        outEl.innerHTML = `
          <div class="avk-chip-row">
            <span class="avk-chip ${blankWarn ? 'avk-chip-error' : rep.identical ? 'avk-chip-success' : 'avk-chip-warn'}">
              ${escHtml(rep.identical && !blankWarn
                ? t('geek.vdiffIdentical')
                : t('geek.vdiffChanged', {
                    mean: Number(rep.mean_diff_pct ?? 0).toFixed(2),
                    max: Number(rep.max_cell_diff_pct ?? 0).toFixed(2),
                    changed: rep.changed_cells ?? 0,
                    total: rep.total_cells ?? 2560,
                  }))}
            </span>
            <span class="avk-mono-badge">${rep.width_a || 0}×${rep.height_a || 0} vs ${rep.width_b || 0}×${rep.height_b || 0}</span>
          </div>
          ${blankWarn ? `<p class="avk-warn-text">${escHtml(t('geek.vdiffBlankWarn'))}</p>` : ''}
          ${hotspots.length ? `
            <div class="avk-hotspot-strip">
              <span class="avk-muted">${escHtml(t('geek.vdiffHotspots'))}:</span>
              ${hotspots.slice(0, 6).map((h) => `<span class="avk-mono-badge">(${h.row},${h.col}) Δ${Number(h.delta_rgb ?? h.delta_luma ?? 0).toFixed(1)}%</span>`).join('')}
            </div>
          ` : ''}
        `;
        showToast(t('geek.vdiffCompareBtn'), 'success');
      } catch (err) {
        outEl.innerHTML = `<p class="avk-warn-text">${escHtml(err.message)}</p>`;
        showToast(err.message, 'error');
      }
    });
    return;
  }

  if (activeSubTab === 'proxy') {
    const traffic = await pumenCall('proxy.traffic', { id: avatar.id, limit: 50 }).catch(() => []);
    let rules = structuredClone(avatar.network?.rewrite_rules || []).map((r) => ({
      remove_request_headers: [],
      body_find: null,
      body_replace: null,
      disable_cache: false,
      ...r,
    }));

    host.innerHTML = `
      <div class="avk-stack-md">
        <section class="avk-panel">
          <div class="avk-panel-head">
            <h3 class="avk-panel-title">${msym('dns')}<span>${escHtml(t('geek.rulesTitle'))}</span></h3>
            <label class="avk-toggle-row">
              <input type="checkbox" id="gkSeclusionChk" ${avatar.network?.seclusion_offline ? 'checked' : ''} />
              <span>${escHtml(t('geek.seclusionToggle'))}</span>
            </label>
          </div>
          <div id="gkRulesList" class="avk-stack-sm"></div>
          <div class="avk-card-actions">
            <button type="button" class="avk-btn avk-btn-tonal" id="gkAddRule">${msym('add')}<span>${escHtml(t('geek.ruleAdd'))}</span></button>
            <button type="button" class="avk-btn avk-btn-filled" id="gkSaveRules">${msym('save')}<span>${escHtml(t('geek.ruleSave'))}</span></button>
          </div>
        </section>

        <!-- Wave 3 Per-Avatar Virtual Hosts, Blocklist & Latency -->
        <section class="avk-panel" id="gkProxyNetControls">
          <h3 class="avk-panel-title">${msym('public')}<span>${escHtml(t('geek.proxyNetTitle'))}</span></h3>
          <div class="avk-form-grid-2">
            <div class="avk-subcard">
              <label class="avk-field">
                <span>${escHtml(t('editor.hostOverrides'))}</span>
                <textarea id="gkHostOverrides" rows="3" class="avk-mono" placeholder="api.example.com=127.0.0.1:8080">${escHtml(formatHostOverridesText(avatar.network?.host_overrides))}</textarea>
              </label>
              <div class="avk-card-actions">
                <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="gkSaveHostsBtn">${msym('save')}<span>${escHtml(t('geek.hostsSaveBtn'))}</span></button>
              </div>
            </div>

            <div class="avk-subcard">
              <label class="avk-field">
                <span>${escHtml(t('editor.blockedHosts'))}</span>
                <textarea id="gkBlockedHosts" rows="3" class="avk-mono" placeholder="*.doubleclick.net">${escHtml((avatar.network?.blocked_hosts || []).join('\n'))}</textarea>
              </label>
              <div class="avk-card-actions">
                <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="gkSaveBlockedBtn">${msym('save')}<span>${escHtml(t('geek.blockedSaveBtn'))}</span></button>
              </div>
            </div>
          </div>

          <div class="avk-inline-form">
            <span class="avk-field-label">${escHtml(t('editor.latencyMs'))}</span>
            <input type="number" class="avk-inline-num" id="gkLatencyMs" min="0" value="${escHtml(avatar.network?.latency_ms || 0)}" />
            <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="gkSaveLatencyBtn">${msym('speed')}<span>${escHtml(t('geek.latencySaveBtn'))}</span></button>
          </div>
        </section>

        <!-- Wave 4: Live Resource-Type Blocking & SSRF Private-Network Guard -->
        <section class="avk-panel" id="gkProxyGuardPanel">
          <h3 class="avk-panel-title">${msym('lock')}<span>${escHtml(t('geek.proxyGuardTitle'))}</span></h3>
          <div class="avk-form-grid-2">
            <div class="avk-subcard">
              <span class="avk-field-label">${escHtml(t('geek.resourceBlockTitle'))}</span>
              <div class="avk-check-grid">
                ${RESOURCE_BLOCK_TYPES.map((rt) => {
                  const checked = (avatar.network?.blocked_resource_types || []).includes(rt);
                  return `<label class="avk-inline-check"><input type="checkbox" data-gk-res-block="${rt}" ${checked ? 'checked' : ''} /><span class="avk-mono">${rt}</span></label>`;
                }).join('')}
              </div>
              <div class="avk-card-actions">
                <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="gkSaveResourceBlockBtn">${msym('save')}<span>${escHtml(t('geek.resourceBlockSaveBtn'))}</span></button>
              </div>
            </div>

            <div class="avk-subcard">
              <span class="avk-field-label">${escHtml(t('geek.ssrfGuardTitle'))}</span>
              <label class="avk-toggle-row">
                <input type="checkbox" id="gkSsrfToggle" ${avatar.network?.block_private_networks ? 'checked' : ''} />
                <span>${escHtml(t('editor.ssrfGuardToggle'))}</span>
              </label>
              <input type="text" class="avk-mono" id="gkSsrfCidrs" value="${escHtml((avatar.network?.blocked_cidrs || []).join(', '))}" placeholder="${escHtml(t('editor.ssrfCidrsPlaceholder'))}" />
              <div class="avk-card-actions">
                <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="gkSaveSsrfBtn">${msym('lock')}<span>${escHtml(t('geek.ssrfGuardSaveBtn'))}</span></button>
              </div>
            </div>
          </div>
        </section>

        <!-- Wave 5: Live EasyList Filter & Per-Host Rate Limit -->
        <section class="avk-panel" id="gkProxyWave5Panel">
          <h3 class="avk-panel-title">${msym('speed')}<span>${escHtml(t('geek.proxyWave5Title'))}</span></h3>
          <div class="avk-form-grid-2">
            <div class="avk-subcard">
              <span class="avk-field-label">${escHtml(t('geek.easylistTitle'))}</span>
              <label class="avk-toggle-row">
                <input type="checkbox" id="gkEasylistEnabled" ${avatar.network?.easylist_enabled ? 'checked' : ''} />
                <span>${escHtml(t('editor.easylistToggle'))}</span>
              </label>
              <label class="avk-toggle-row">
                <input type="checkbox" id="gkEasylistBuiltin" checked />
                <span>${escHtml(t('geek.easylistBuiltinToggle'))}</span>
              </label>
              <textarea id="gkEasylistRules" rows="2" class="avk-mono" placeholder="${escHtml(t('editor.easylistRulesPlaceholder'))}">${escHtml((avatar.network?.easylist_rules || []).join('\n'))}</textarea>
              <div class="avk-card-actions">
                <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="gkSaveEasylistBtn">${msym('save')}<span>${escHtml(t('geek.easylistSaveBtn'))}</span></button>
              </div>
            </div>

            <div class="avk-subcard">
              <span class="avk-field-label">${escHtml(t('geek.rateLimitTitle'))}</span>
              <div class="avk-form-grid-2">
                <label class="avk-field">
                  <span>${escHtml(t('editor.rateLimitMs'))}</span>
                  <input type="number" min="0" id="gkRateLimitMs" value="${escHtml(avatar.network?.host_rate_limit_ms || 0)}" placeholder="0" />
                </label>
                <label class="avk-field">
                  <span>${escHtml(t('editor.rateLimitBurst'))}</span>
                  <input type="number" min="0" max="64" id="gkRateLimitBurst" value="${escHtml(avatar.network?.host_rate_limit_burst || 0)}" placeholder="1" />
                </label>
              </div>
              <div class="avk-card-actions">
                <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="gkSaveRateLimitBtn">${msym('speed')}<span>${escHtml(t('geek.rateLimitSaveBtn'))}</span></button>
              </div>
            </div>
          </div>
        </section>

        <section class="avk-panel">
          <div class="avk-panel-head">
            <h3 class="avk-panel-title">${msym('query_stats')}<span>${escHtml(t('geek.trafficTitle'))} (${traffic.length})</span></h3>
            <div class="avk-head-actions">
              <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="gkExportHarBtn">${msym('download')}<span>${escHtml(t('geek.exportHarBtn'))}</span></button>
              <button type="button" class="avk-btn avk-btn-outlined avk-btn-sm" id="gkClearTrafficBtn">${msym('delete_sweep')}<span>${escHtml(t('geek.trafficClearBtn'))}</span></button>
              <button type="button" class="avk-btn avk-btn-text avk-btn-sm" id="gkReloadTraffic">${msym('refresh')}<span>${escHtml(t('common.refresh'))}</span></button>
            </div>
          </div>
          <div class="avk-table-wrap">
            <table class="avk-table">
              <thead><tr><th>Time</th><th>Method</th><th>Target</th><th>Status</th><th>Matched Rule</th></tr></thead>
              <tbody>
                ${traffic.length ? traffic.map((tr) => `
                  <tr>
                    <td class="avk-mono">${escHtml(shortTime(tr.timestamp))}</td>
                    <td class="avk-mono">${escHtml(tr.method)}</td>
                    <td class="avk-mono avk-truncate-cell">${escHtml(tr.target)}</td>
                    <td><span class="avk-chip ${String(tr.status).startsWith('503') ? 'avk-chip-warn' : 'avk-chip-success'}">${escHtml(tr.status)}</span></td>
                    <td>${escHtml(tr.matched_rule || '—')}</td>
                  </tr>
                `).join('') : `<tr><td colspan="5" class="avk-muted">${escHtml(t('common.noData'))}</td></tr>`}
              </tbody>
            </table>
          </div>
        </section>
      </div>
    `;

    const rulesList = host.querySelector('#gkRulesList');
    const drawRules = () => {
      if (!rules.length) {
        rulesList.innerHTML = `<p class="avk-muted">${escHtml(t('common.noData'))}</p>`;
        return;
      }
      rulesList.innerHTML = rules.map((r, i) => `
        <div class="avk-subcard">
          <div class="avk-subcard-row">
            <label class="avk-inline-check"><input type="checkbox" data-rl-en="${i}" ${r.enabled ? 'checked' : ''} /><input type="text" data-rl-name="${i}" value="${escHtml(r.name)}" placeholder="Rule name" /></label>
            <button type="button" class="avk-btn avk-btn-text avk-btn-danger-text" data-rl-del="${i}">${msym('delete')}</button>
          </div>
          <div class="avk-rule-card-grid">
            <input type="text" class="avk-mono" data-rl-pat="${i}" value="${escHtml(r.url_pattern)}" placeholder="*example.com*" />
            <input type="text" class="avk-mono" data-rl-ua="${i}" value="${escHtml(r.set_request_headers?.['User-Agent'] || '')}" placeholder="Override User-Agent" />
            <input type="text" class="avk-mono avk-span-full" data-rl-rem="${i}" value="${escHtml((r.remove_request_headers || []).join(', '))}" placeholder="${escHtml(t('editor.removeReqHeaders'))}" />
            <input type="text" class="avk-mono" data-rl-find="${i}" value="${escHtml(r.body_find || '')}" placeholder="${escHtml(t('editor.bodyFind'))}" />
            <input type="text" class="avk-mono" data-rl-rep="${i}" value="${escHtml(r.body_replace || '')}" placeholder="${escHtml(t('editor.bodyReplace'))}" />
          </div>
          <label class="avk-toggle-row">
            <input type="checkbox" data-rl-nocache="${i}" ${r.disable_cache ? 'checked' : ''} />
            <span>${escHtml(t('editor.disableCache'))}</span>
          </label>
          <textarea rows="2" class="avk-mono" data-rl-body="${i}" placeholder="${escHtml(t('editor.replaceBody'))}">${escHtml(r.replace_body || '')}</textarea>
        </div>
      `).join('');
      rulesList.querySelectorAll('[data-rl-en]').forEach((el) => el.addEventListener('change', () => { rules[Number(el.dataset.rlEn)].enabled = el.checked; }));
      rulesList.querySelectorAll('[data-rl-name]').forEach((el) => el.addEventListener('input', () => { rules[Number(el.dataset.rlName)].name = el.value; }));
      rulesList.querySelectorAll('[data-rl-pat]').forEach((el) => el.addEventListener('input', () => { rules[Number(el.dataset.rlPat)].url_pattern = el.value; }));
      rulesList.querySelectorAll('[data-rl-ua]').forEach((el) => el.addEventListener('input', () => {
        const idx = Number(el.dataset.rlUa);
        if (!rules[idx].set_request_headers) rules[idx].set_request_headers = {};
        if (el.value.trim()) rules[idx].set_request_headers['User-Agent'] = el.value.trim();
        else delete rules[idx].set_request_headers['User-Agent'];
      }));
      rulesList.querySelectorAll('[data-rl-rem]').forEach((el) => el.addEventListener('input', () => {
        rules[Number(el.dataset.rlRem)].remove_request_headers = el.value.split(',').map((s) => s.trim()).filter(Boolean);
      }));
      rulesList.querySelectorAll('[data-rl-find]').forEach((el) => el.addEventListener('input', () => {
        rules[Number(el.dataset.rlFind)].body_find = el.value ? el.value : null;
      }));
      rulesList.querySelectorAll('[data-rl-rep]').forEach((el) => el.addEventListener('input', () => {
        rules[Number(el.dataset.rlRep)].body_replace = el.value ? el.value : null;
      }));
      rulesList.querySelectorAll('[data-rl-nocache]').forEach((el) => el.addEventListener('change', () => {
        rules[Number(el.dataset.rlNocache)].disable_cache = el.checked;
      }));
      rulesList.querySelectorAll('[data-rl-body]').forEach((el) => el.addEventListener('input', () => {
        const v = el.value;
        rules[Number(el.dataset.rlBody)].replace_body = v ? v : null;
      }));
      rulesList.querySelectorAll('[data-rl-del]').forEach((el) => el.addEventListener('click', () => {
        rules.splice(Number(el.dataset.rlDel), 1);
        drawRules();
      }));
    };
    drawRules();

    host.querySelector('#gkAddRule')?.addEventListener('click', () => {
      rules.push({
        id: `rule-${Date.now()}`,
        name: `Rewrite #${rules.length + 1}`,
        enabled: true,
        url_pattern: '*',
        set_request_headers: {},
        remove_request_headers: [],
        set_response_headers: {},
        replace_status: null,
        replace_content_type: null,
        replace_body: null,
        body_find: null,
        body_replace: null,
        disable_cache: false,
      });
      drawRules();
    });
    host.querySelector('#gkSaveRules')?.addEventListener('click', async () => {
      try {
        await pumenCall('proxy.rules_set', { id: avatar.id, rules });
        showToast(t('geek.ruleSave'), 'success');
      } catch (err) { showToast(err.message, 'error'); }
    });
    host.querySelector('#gkSeclusionChk')?.addEventListener('change', async (e) => {
      try {
        await pumenCall('proxy.seclusion', { id: avatar.id, offline: e.target.checked });
        showToast(e.target.checked ? t('avatars.badgeSeclusion') : 'Online', 'success');
        renderGeekSubTab(host, avatar, state, ctx);
      } catch (err) { showToast(err.message, 'error'); }
    });
    host.querySelector('#gkReloadTraffic')?.addEventListener('click', () => renderGeekSubTab(host, avatar, state, ctx));
    host.querySelector('#gkSaveHostsBtn')?.addEventListener('click', async () => {
      const host_overrides = parseHostOverridesText(host.querySelector('#gkHostOverrides').value);
      try {
        const res = await pumenCall('proxy.set_host_overrides', { avatar_id: avatar.id, host_overrides });
        avatar.network.host_overrides = host_overrides;
        showToast(`${t('geek.hostsSaveBtn')}: ${res.count ?? Object.keys(host_overrides).length}`, 'success');
      } catch (err) { showToast(err.message, 'error'); }
    });
    host.querySelector('#gkSaveBlockedBtn')?.addEventListener('click', async () => {
      const blocked_hosts = host.querySelector('#gkBlockedHosts').value
        .split(/\r?\n/)
        .map((s) => s.trim())
        .filter(Boolean);
      try {
        const res = await pumenCall('proxy.set_blocked_hosts', { avatar_id: avatar.id, blocked_hosts });
        avatar.network.blocked_hosts = blocked_hosts;
        showToast(`${t('geek.blockedSaveBtn')}: ${res.count ?? blocked_hosts.length}`, 'success');
      } catch (err) { showToast(err.message, 'error'); }
    });
    host.querySelector('#gkSaveLatencyBtn')?.addEventListener('click', async () => {
      const latency_ms = Math.max(0, Number(host.querySelector('#gkLatencyMs').value) || 0);
      try {
        await pumenCall('proxy.set_latency', { avatar_id: avatar.id, latency_ms });
        avatar.network.latency_ms = latency_ms;
        showToast(`${t('geek.latencySaveBtn')}: ${latency_ms} ms`, 'success');
      } catch (err) { showToast(err.message, 'error'); }
    });
    host.querySelector('#gkSaveResourceBlockBtn')?.addEventListener('click', async () => {
      const blocked_resource_types = [...host.querySelectorAll('[data-gk-res-block]:checked')].map((el) => el.dataset.gkResBlock);
      try {
        await pumenCall('proxy.set_resource_block', { avatar_id: avatar.id, blocked_resource_types });
        avatar.network.blocked_resource_types = blocked_resource_types;
        showToast(`${t('geek.resourceBlockSaveBtn')} (${blocked_resource_types.length})`, 'success');
      } catch (err) { showToast(err.message, 'error'); }
    });
    host.querySelector('#gkSaveSsrfBtn')?.addEventListener('click', async () => {
      const block_private_networks = Boolean(host.querySelector('#gkSsrfToggle')?.checked);
      const blocked_cidrs = (host.querySelector('#gkSsrfCidrs')?.value || '')
        .split(/[,\r\n]+/)
        .map((s) => s.trim())
        .filter(Boolean);
      try {
        await pumenCall('proxy.set_ssrf_guard', { avatar_id: avatar.id, block_private_networks, blocked_cidrs });
        avatar.network.block_private_networks = block_private_networks;
        avatar.network.blocked_cidrs = blocked_cidrs;
        showToast(`${t('geek.ssrfGuardSaveBtn')} (${block_private_networks ? 'ON' : 'OFF'})`, 'success');
      } catch (err) { showToast(err.message, 'error'); }
    });
    host.querySelector('#gkSaveEasylistBtn')?.addEventListener('click', async () => {
      const enabled = Boolean(host.querySelector('#gkEasylistEnabled')?.checked);
      const use_builtin_trackers = Boolean(host.querySelector('#gkEasylistBuiltin')?.checked);
      const rules = (host.querySelector('#gkEasylistRules')?.value || '')
        .split(/\r?\n/)
        .map((s) => s.trim())
        .filter(Boolean);
      try {
        const res = await pumenCall('proxy.set_easylist', { avatar_id: avatar.id, enabled, rules, use_builtin_trackers });
        avatar.network.easylist_enabled = enabled;
        avatar.network.easylist_rules = rules;
        showToast(`${t('geek.easylistSaveBtn')} (${enabled ? 'ON' : 'OFF'} · ${res.rule_count ?? rules.length})`, 'success');
      } catch (err) { showToast(err.message, 'error'); }
    });
    host.querySelector('#gkSaveRateLimitBtn')?.addEventListener('click', async () => {
      const host_rate_limit_ms = Math.max(0, Math.trunc(Number(host.querySelector('#gkRateLimitMs')?.value) || 0));
      const burstRaw = Math.max(0, Math.min(64, Math.trunc(Number(host.querySelector('#gkRateLimitBurst')?.value) || 0)));
      const payload = { avatar_id: avatar.id, host_rate_limit_ms };
      if (burstRaw > 0) payload.host_rate_limit_burst = burstRaw;
      try {
        const res = await pumenCall('proxy.set_rate_limit', payload);
        avatar.network.host_rate_limit_ms = host_rate_limit_ms;
        avatar.network.host_rate_limit_burst = burstRaw;
        showToast(`${t('geek.rateLimitSaveBtn')} (${host_rate_limit_ms} ms / burst ${res.host_rate_limit_burst ?? (burstRaw || 1)})`, 'success');
      } catch (err) { showToast(err.message, 'error'); }
    });
    host.querySelector('#gkClearTrafficBtn')?.addEventListener('click', async () => {
      try {
        await pumenCall('proxy.traffic_clear', { avatar_id: avatar.id });
        showToast(t('geek.trafficClearBtn'), 'success');
        renderGeekSubTab(host, avatar, state, ctx);
      } catch (err) { showToast(err.message, 'error'); }
    });
    host.querySelector('#gkExportHarBtn')?.addEventListener('click', async () => {
      try {
        const har = await pumenCall('network.export_har', { avatar_id: avatar.id });
        const count = har?.log?.entries?.length ?? 0;
        downloadFile(`${avatar.id}-network.har`, JSON.stringify(har, null, 2), 'application/json');
        showToast(`${t('geek.exportHarBtn')} (${count} entries)`, 'success');
      } catch (err) { showToast(err.message, 'error'); }
    });
    return;
  }

  // Process Tree, Live Resource Telemetry (debug.metrics) & Anti-Cheat-Guarded Read-Only Inspection + Pattern Search + String Extraction
  const [procs, metrics] = await Promise.all([
    pumenCall('debug.procs', { id: avatar.id }).catch(() => []),
    pumenCall('debug.metrics', { avatar_id: avatar.id }).catch(() => null),
  ]);
  let selectedPid = procs[0] ? procs[0].pid : state.pid;
  const metricByPid = new Map((metrics?.processes || []).map((mp) => [mp.pid, mp]));

  host.innerHTML = `
    <div class="avk-stack-md">
      <div class="avk-callout avk-status-card" data-tone="warn">
        ${msym('lock')}
        <div>
          <strong>${escHtml(t('geek.safetyBannerTitle'))}</strong>
          <p>${escHtml(t('geek.safetyBannerDesc'))}</p>
        </div>
      </div>

      <!-- Wave 3 Live Resource Telemetry Bar (debug.metrics) -->
      <section class="avk-panel" id="gkMetricsPanel">
        <div class="avk-panel-head">
          <h3 class="avk-panel-title">${msym('bar_chart')}<span>${escHtml(t('geek.metricsTitle'))}</span></h3>
          <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="gkRefreshMetricsBtn">${msym('refresh')}<span>${escHtml(t('common.refresh'))}</span></button>
        </div>
        <div class="avk-metrics-bar" id="gkMetricsBar">
          <div class="avk-metric-mini">
            <span class="avk-metric-mini-label">${escHtml(t('geek.metricsProcs'))}</span>
            <span class="avk-metric-mini-val">${metrics ? metrics.process_count : procs.length}</span>
          </div>
          <div class="avk-metric-mini">
            <span class="avk-metric-mini-label">${escHtml(t('geek.metricsThreads'))}</span>
            <span class="avk-metric-mini-val">${metrics ? metrics.total_threads : '—'}</span>
          </div>
          <div class="avk-metric-mini">
            <span class="avk-metric-mini-label">${escHtml(t('geek.metricsWs'))}</span>
            <span class="avk-metric-mini-val">${metrics ? `${Number(metrics.total_working_set_mb).toFixed(1)} MB` : '—'}</span>
          </div>
          <div class="avk-metric-mini">
            <span class="avk-metric-mini-label">${escHtml(t('geek.metricsPrivate'))}</span>
            <span class="avk-metric-mini-val">${metrics ? `${Number(metrics.total_private_mb).toFixed(1)} MB` : '—'}</span>
          </div>
        </div>
      </section>

      <section class="avk-panel">
        <div class="avk-panel-head">
          <h3 class="avk-panel-title">${msym('account_tree')}<span>${escHtml(t('geek.procTreeTitle'))}</span></h3>
          <div class="avk-head-actions">
            ${state.suspended
              ? `<button type="button" class="avk-btn avk-btn-filled" id="gkResumeBtn">${msym('play_arrow')}<span>${escHtml(t('geek.procResume'))}</span></button>`
              : `<button type="button" class="avk-btn avk-btn-tonal" id="gkSuspendBtn">${msym('pause')}<span>${escHtml(t('geek.procSuspend'))}</span></button>`}
          </div>
        </div>
        <div class="avk-table-wrap">
          <table class="avk-table">
            <thead><tr><th>PID</th><th>PPID</th><th>Executable</th><th>Threads</th><th>Working Set</th><th>Private</th><th></th></tr></thead>
            <tbody>
              ${procs.map((pr) => {
                const mp = metricByPid.get(pr.pid);
                const privMb = mp ? `${(mp.private_bytes / (1024 * 1024)).toFixed(1)} MB` : '—';
                return `
                  <tr>
                    <td class="avk-mono">${pr.pid}</td>
                    <td class="avk-mono">${pr.parent_pid}</td>
                    <td class="avk-mono">${escHtml(pr.exe_name)}</td>
                    <td class="avk-mono">${mp ? mp.threads : '—'}</td>
                    <td class="avk-mono">${pr.working_set_mb.toFixed(1)} MB</td>
                    <td class="avk-mono">${privMb}</td>
                    <td><button type="button" class="avk-btn avk-btn-text" data-pick-pid="${pr.pid}">${pr.pid === selectedPid ? '● Selected' : 'Select'}</button></td>
                  </tr>
                `;
              }).join('')}
            </tbody>
          </table>
        </div>
      </section>

      <section class="avk-panel">
        <div class="avk-head-actions">
          <span class="avk-mono-badge" id="gkPidLabel">Target PID: ${selectedPid || '—'}</span>
          <button type="button" class="avk-btn avk-btn-tonal" id="gkModulesBtn">${msym('layers')}<span>${escHtml(t('geek.loadModules'))}</span></button>
          <button type="button" class="avk-btn avk-btn-tonal" id="gkMemMapBtn">${msym('memory')}<span>${escHtml(t('geek.loadMemMap'))}</span></button>
        </div>
        <div id="gkInspectResult" class="avk-stack-sm"></div>

        <div class="avk-subcard">
          <h4 class="avk-subhead">${msym('search')}<span>${escHtml(t('geek.memSearchTitle'))}</span></h4>
          <div class="avk-inline-form">
            <input type="text" class="avk-mono" id="gkMemSearchQuery" placeholder="${escHtml(t('geek.memSearchQuery'))}" />
            <label class="avk-inline-check">
              <input type="checkbox" id="gkMemSearchHex" />
              <span>${escHtml(t('geek.memSearchHex'))}</span>
            </label>
            <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="gkMemSearchBtn">${msym('search')}<span>${escHtml(t('geek.memSearchBtn'))}</span></button>
          </div>
          <div id="gkMemSearchOut" class="avk-stack-sm"></div>
        </div>

        <!-- Wave 3 Guarded Printable String Extractor (debug.extract_strings) -->
        <div class="avk-subcard" id="gkExtractStringsCard">
          <h4 class="avk-subhead">${msym('text_fields')}<span>${escHtml(t('geek.stringsTitle'))}</span></h4>
          <div class="avk-inline-form">
            <label class="avk-inline-check">
              <span>${escHtml(t('geek.stringsMinLen'))}</span>
              <input type="number" class="avk-inline-num" id="gkStrMinLen" min="4" max="64" value="6" />
            </label>
            <label class="avk-inline-check">
              <span>${escHtml(t('geek.stringsMaxRes'))}</span>
              <input type="number" class="avk-inline-num" id="gkStrMaxResults" min="10" max="500" value="60" />
            </label>
            <button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" id="gkExtractStringsBtn">${msym('text_fields')}<span>${escHtml(t('geek.stringsExtractBtn'))}</span></button>
          </div>
          <div id="gkStringsOut" class="avk-stack-sm"></div>
        </div>

        <div class="avk-subcard">
          <h4 class="avk-subhead">${escHtml(t('geek.readMemTitle'))}</h4>
          <div class="avk-inline-form">
            <input type="text" class="avk-mono" id="gkMemAddr" value="0x00007ff614000000" placeholder="${escHtml(t('geek.readMemAddr'))}" />
            <input type="number" id="gkMemSize" min="16" max="1024" value="128" placeholder="${escHtml(t('geek.readMemSize'))}" />
            <button type="button" class="avk-btn avk-btn-outlined" id="gkReadMemBtn">${msym('visibility')}<span>${escHtml(t('geek.readMemBtn'))}</span></button>
          </div>
          <pre id="gkHexOut" class="avk-code-box">—</pre>
        </div>
      </section>
    </div>
  `;

  const pidLabel = host.querySelector('#gkPidLabel');
  const inspectOut = host.querySelector('#gkInspectResult');

  const runReadMemory = async () => {
    try {
      const res = await pumenCall('debug.read_memory', {
        id: avatar.id,
        pid: selectedPid,
        address: host.querySelector('#gkMemAddr').value.trim(),
        size: Number(host.querySelector('#gkMemSize').value) || 128,
      });
      host.querySelector('#gkHexOut').textContent = `PID ${res.pid} @ ${res.address} (${res.bytes_read} bytes)\nHEX:   ${res.hex}\nASCII: ${res.ascii}`;
    } catch (err) {
      host.querySelector('#gkHexOut').textContent = `Blocked / Error: ${err.message}`;
    }
  };

  host.querySelectorAll('[data-pick-pid]').forEach((b) => {
    b.addEventListener('click', () => {
      selectedPid = Number(b.dataset.pickPid);
      pidLabel.textContent = `Target PID: ${selectedPid}`;
      host.querySelectorAll('[data-pick-pid]').forEach((x) => {
        x.textContent = Number(x.dataset.pickPid) === selectedPid ? '● Selected' : 'Select';
      });
    });
  });

  host.querySelector('#gkSuspendBtn')?.addEventListener('click', async () => {
    try {
      const r = await pumenCall('debug.suspend', { id: avatar.id });
      showToast(`Suspended ${r.suspended_processes} processes`, 'success');
      ctx.refresh();
    } catch (err) { showToast(err.message, 'error'); }
  });

  host.querySelector('#gkResumeBtn')?.addEventListener('click', async () => {
    try {
      const r = await pumenCall('debug.resume', { id: avatar.id });
      showToast(`Resumed ${r.resumed_processes} processes`, 'success');
      ctx.refresh();
    } catch (err) { showToast(err.message, 'error'); }
  });

  host.querySelector('#gkModulesBtn')?.addEventListener('click', async () => {
    try {
      const mods = await pumenCall('debug.modules', { id: avatar.id, pid: selectedPid });
      inspectOut.innerHTML = `
        <div class="avk-table-wrap"><table class="avk-table">
          <thead><tr><th>Module</th><th>Base Address</th><th>Size</th><th>Path</th></tr></thead>
          <tbody>${mods.map((m) => `<tr><td class="avk-mono">${escHtml(m.name)}</td><td class="avk-mono">${escHtml(m.base_address)}</td><td class="avk-mono">${formatBytes(m.size_bytes)}</td><td class="avk-mono avk-truncate-cell">${escHtml(m.path)}</td></tr>`).join('')}</tbody>
        </table></div>`;
    } catch (err) { showToast(err.message, 'error'); }
  });

  host.querySelector('#gkMemMapBtn')?.addEventListener('click', async () => {
    try {
      const regs = await pumenCall('debug.memory_map', { id: avatar.id, pid: selectedPid, limit: 48 });
      inspectOut.innerHTML = `
        <div class="avk-table-wrap"><table class="avk-table">
          <thead><tr><th>Base Address</th><th>Size</th><th>State</th><th>Protect</th><th>Type</th></tr></thead>
          <tbody>${regs.map((rg) => `<tr><td class="avk-mono"><button type="button" class="avk-link-btn" data-use-addr="${escHtml(rg.base_address)}">${escHtml(rg.base_address)}</button></td><td class="avk-mono">${formatBytes(rg.size_bytes)}</td><td>${escHtml(rg.state)}</td><td class="avk-mono">${escHtml(rg.protect)}</td><td>${escHtml(rg.region_type)}</td></tr>`).join('')}</tbody>
        </table></div>`;
      inspectOut.querySelectorAll('[data-use-addr]').forEach((b) => {
        b.addEventListener('click', () => { host.querySelector('#gkMemAddr').value = b.dataset.useAddr; });
      });
    } catch (err) { showToast(err.message, 'error'); }
  });

  host.querySelector('#gkMemSearchBtn')?.addEventListener('click', async () => {
    const query = host.querySelector('#gkMemSearchQuery').value.trim();
    const hex_mode = host.querySelector('#gkMemSearchHex').checked;
    const out = host.querySelector('#gkMemSearchOut');
    if (!query) return showToast(t('geek.memSearchQuery'), 'warn');
    try {
      const res = await pumenCall('debug.search_memory', {
        id: avatar.id,
        pid: selectedPid,
        query,
        hex_mode,
        max_matches: 24,
      });
      const hits = Array.isArray(res) ? res : (res?.matches || []);
      if (!hits.length) {
        out.innerHTML = `<p class="avk-muted">${escHtml(t('geek.memSearchNoMatch'))}</p>`;
        return;
      }
      out.innerHTML = `
        <div class="avk-table-wrap"><table class="avk-table">
          <thead><tr><th>Address</th><th>Protect</th><th>ASCII Preview</th><th></th></tr></thead>
          <tbody>
            ${hits.map((h) => `
              <tr>
                <td class="avk-mono">${escHtml(h.address)}</td>
                <td><span class="avk-chip avk-chip-subtle">${escHtml(h.region_protect || 'R')}</span></td>
                <td class="avk-mono avk-truncate-cell" title="${escHtml(h.context_ascii || '')}">${escHtml(h.context_ascii || h.context_hex || '')}</td>
                <td><button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" data-jump-hex="${escHtml(h.address)}">${escHtml(t('geek.memSearchJumpHex'))}</button></td>
              </tr>
            `).join('')}
          </tbody>
        </table></div>
      `;
      out.querySelectorAll('[data-jump-hex]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          host.querySelector('#gkMemAddr').value = btn.dataset.jumpHex;
          await runReadMemory();
        });
      });
    } catch (err) {
      out.innerHTML = `<p class="avk-warn-text">${escHtml(err.message)}</p>`;
    }
  });

  host.querySelector('#gkRefreshMetricsBtn')?.addEventListener('click', () => renderGeekSubTab(host, avatar, state, ctx));

  host.querySelector('#gkExtractStringsBtn')?.addEventListener('click', async () => {
    const min_len = Math.max(4, Number(host.querySelector('#gkStrMinLen')?.value) || 6);
    const max_results = Math.max(10, Math.min(500, Number(host.querySelector('#gkStrMaxResults')?.value) || 60));
    const out = host.querySelector('#gkStringsOut');
    try {
      const list = await pumenCall('debug.extract_strings', {
        avatar_id: avatar.id,
        pid: selectedPid,
        min_len,
        max_results,
      });
      const rows = Array.isArray(list) ? list : [];
      if (!rows.length) {
        out.innerHTML = `<p class="avk-muted">${escHtml(t('geek.stringsEmpty'))}</p>`;
        return;
      }
      out.innerHTML = `
        <div class="avk-table-wrap"><table class="avk-table">
          <thead><tr><th>Address</th><th>Encoding</th><th>Text</th><th></th></tr></thead>
          <tbody>
            ${rows.map((it) => `
              <tr>
                <td class="avk-mono">${escHtml(it.address)}</td>
                <td><span class="avk-chip ${it.encoding === 'UTF-16LE' ? 'avk-chip-primary' : 'avk-chip-subtle'}">${escHtml(it.encoding || 'UTF-8')}</span></td>
                <td class="avk-mono avk-truncate-cell" title="${escHtml(it.text || '')}">${escHtml(it.text || '')}</td>
                <td><button type="button" class="avk-btn avk-btn-tonal avk-btn-sm" data-str-jump-hex="${escHtml(it.address)}">${escHtml(t('geek.memSearchJumpHex'))}</button></td>
              </tr>
            `).join('')}
          </tbody>
        </table></div>
      `;
      out.querySelectorAll('[data-str-jump-hex]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          host.querySelector('#gkMemAddr').value = btn.dataset.strJumpHex;
          await runReadMemory();
        });
      });
    } catch (err) {
      out.innerHTML = `<p class="avk-warn-text">${escHtml(err.message)}</p>`;
    }
  });

  host.querySelector('#gkReadMemBtn')?.addEventListener('click', runReadMemory);
}
