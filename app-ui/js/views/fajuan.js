/*
 * views/fajuan.js - Physical Component Deconstruction & Selective Slice Transplant module.
 * Powers `home.deconstruct` (8-slice read-only inventory with ABE disclosure) and
 * `home.transplant` (lock-safe selective physical slice copy), mounted in both
 * Kernels & Takeover and the Avatar Inspector Swap tab.
 */
import { pumenCall } from '../bridge.js';
import { t } from '../i18n.js';
import { msym } from '../icons.js';
import { escHtml, formatBytes, showToast } from '../ui-helpers.js';

const SLICE_ORDER = [
  'bookmarks',
  'preferences',
  'extensions',
  'local_storage',
  'indexed_db',
  'cache',
  'history',
  'cookies_db',
];

function sliceLabel(kind) {
  const key = `deconstruct.slice.${kind}`;
  const val = t(key);
  return val === key ? kind : val;
}

function renderReportHtml(rep) {
  if (!rep) return '';
  const copied = rep.copied_slices || [];
  const skipped = rep.skipped_slices || [];
  const summaryText = t('deconstruct.reportSummary', {
    slices: copied.length,
    files: rep.files_copied ?? 0,
    bytes: formatBytes(rep.bytes_copied || 0),
  });
  return `
    <div class="avk-callout avk-status-card" data-tone="${rep.warning ? 'warn' : 'success'}">
      ${msym(rep.warning ? 'warning' : 'check_circle')}
      <div class="avk-stack-sm">
        <strong>${escHtml(t('deconstruct.reportTitle'))}: ${escHtml(summaryText)}</strong>
        <div class="avk-badge-strip">
          ${copied.map((c) => `<span class="avk-chip avk-chip-success">✓ ${escHtml(c)}</span>`).join('')}
          ${skipped.map((sk) => `<span class="avk-chip avk-chip-neutral">${escHtml(sk)}</span>`).join('')}
        </div>
        ${rep.warning ? `<p class="avk-warn-text">${escHtml(rep.warning)}</p>` : ''}
      </div>
    </div>
  `;
}

/**
 * Mount the Physical Component Deconstruction & Slice Transplant card into `host`.
 * Returns `{ analyzeExternalDir(dir) }` so parent views can trigger quick deconstruction.
 */
export function mountDeconstructTransplantCard(
  host,
  {
    avatars = [],
    runningIds = new Set(),
    discoveredProfiles = [],
    fixedTargetAvatarId = '',
    compact = false,
    onTransplanted = null,
  } = {}
) {
  if (!host) return { analyzeExternalDir: () => {} };

  const idPrefix = compact ? 'insDec' : 'dec';
  const defaultSourceAv = avatars.find((a) => a.id !== fixedTargetAvatarId) || avatars[0] || null;
  const defaultTargetAv = fixedTargetAvatarId
    ? avatars.find((a) => a.id === fixedTargetAvatarId) || null
    : avatars.find((a) => !runningIds.has(a.id) && a.id !== defaultSourceAv?.id)
      || avatars.find((a) => !runningIds.has(a.id))
      || avatars[0]
      || null;

  let sourceMode = fixedTargetAvatarId ? 'dir' : 'avatar';
  if (sourceMode === 'dir' && !discoveredProfiles.length && defaultSourceAv) {
    sourceMode = 'avatar';
  }
  let sourceAvatarId = defaultSourceAv?.id || '';
  let sourceDir = discoveredProfiles[0]?.profile_dir || '';
  let targetAvatarId = fixedTargetAvatarId || defaultTargetAv?.id || '';
  let lastAnalysis = null;
  let lastReport = null;

  function render() {
    const modeAvatar = sourceMode === 'avatar';
    const targetOptions = avatars.map((a) => {
      const isRun = runningIds.has(a.id);
      return `<option value="${escHtml(a.id)}" ${a.id === targetAvatarId ? 'selected' : ''}>${escHtml(a.name)}${isRun ? ` (${escHtml(t('common.running'))})` : ''}</option>`;
    }).join('');

    const sourceOptions = avatars.map((a) =>
      `<option value="${escHtml(a.id)}" ${a.id === sourceAvatarId ? 'selected' : ''}>${escHtml(a.name)} (${escHtml(a.dojo || '默认道场')})</option>`
    ).join('');

    const quickPills = discoveredProfiles.length
      ? `<div class="avk-pill-strip">
          ${discoveredProfiles.map((pr, idx) => `
            <button type="button" class="avk-domain-pill" data-dec-quick-dir="${idx}" title="${escHtml(pr.profile_dir)}">
              ${escHtml(pr.browser_name || pr.id)}
            </button>
          `).join('')}
        </div>`
      : '';

    const slicesHtml = lastAnalysis
      ? (() => {
          const map = new Map((lastAnalysis.slices || []).map((sl) => [sl.kind, sl]));
          const ordered = SLICE_ORDER.map((k) => map.get(k)).filter(Boolean);
          const extra = (lastAnalysis.slices || []).filter((sl) => !SLICE_ORDER.includes(sl.kind));
          const allSlices = [...ordered, ...extra];

          return `
            <div class="avk-callout avk-status-card" data-tone="primary">
              ${msym('layers')}
              <div class="avk-stack-sm" style="flex:1;min-width:0">
                <div class="avk-badge-strip">
                  <span class="avk-chip avk-chip-primary">${escHtml(t('deconstruct.engineLabel'))}: ${escHtml(lastAnalysis.engine_guess || 'unknown')}</span>
                  <span class="avk-mono-badge">${escHtml(t('deconstruct.totalSizeLabel'))}: ${escHtml(formatBytes(lastAnalysis.total_bytes || 0))}</span>
                </div>
                <div class="avk-url-line">${escHtml(lastAnalysis.source_dir || '')}</div>
              </div>
            </div>

            <div class="avk-slice-list" id="${idPrefix}SlicesList">
              ${allSlices.map((sl) => {
                const precheck = sl.exists && sl.portable && (sl.kind === 'bookmarks' || sl.kind === 'preferences');
                return `
                  <div class="avk-slice-row ${sl.exists ? '' : 'is-missing'}" data-slice-kind="${escHtml(sl.kind)}">
                    <div class="avk-slice-head">
                      <label class="avk-inline-check">
                        <input type="checkbox" name="${idPrefix}_slice" value="${escHtml(sl.kind)}" ${precheck ? 'checked' : ''} ${sl.exists ? '' : 'disabled'} />
                        <strong>${escHtml(sliceLabel(sl.kind))}</strong>
                      </label>
                      <div class="avk-slice-meta">
                        <span class="avk-chip ${sl.exists ? 'avk-chip-success' : 'avk-chip-neutral'}">${escHtml(sl.exists ? t('deconstruct.sliceExists') : t('deconstruct.sliceMissing'))}</span>
                        <span class="avk-mono-badge">${escHtml(t('deconstruct.sliceFiles', { count: sl.file_count ?? 0 }))} · ${escHtml(formatBytes(sl.total_bytes || 0))}</span>
                        <span class="avk-chip ${sl.portable ? 'avk-chip-primary' : 'avk-chip-warn'}">${escHtml(sl.portable ? t('deconstruct.slicePortable') : t('deconstruct.sliceNonPortable'))}</span>
                      </div>
                    </div>
                    <div class="avk-url-line">${escHtml(sl.rel_path || '')}</div>
                    ${sl.note ? `<div class="avk-slice-note ${sl.kind === 'cookies_db' ? 'avk-warn-text' : ''}">${escHtml(sl.note)}</div>` : ''}
                  </div>
                `;
              }).join('')}
            </div>

            <div class="avk-subcard">
              <div class="avk-form-grid-2">
                ${fixedTargetAvatarId
                  ? `<div class="avk-field avk-span-full"><span>${escHtml(t('deconstruct.targetAvatar'))}</span><div class="avk-mono-badge">${escHtml(avatars.find((a) => a.id === fixedTargetAvatarId)?.name || fixedTargetAvatarId)}</div></div>`
                  : `<label class="avk-field avk-span-full">
                      <span>${escHtml(t('deconstruct.targetAvatar'))}</span>
                      <select id="${idPrefix}TargetAvatar">
                        ${avatars.length ? targetOptions : `<option value="">${escHtml(t('common.noData'))}</option>`}
                      </select>
                    </label>`}
              </div>
              <label class="avk-toggle-row">
                <input type="checkbox" id="${idPrefix}ForceHot" />
                <span>${escHtml(t('deconstruct.forceHot'))}</span>
              </label>
              <div class="avk-card-actions">
                <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="${idPrefix}TransplantBtn" ${avatars.length ? '' : 'disabled'}>
                  ${msym('swap_horiz')}<span>${escHtml(t('deconstruct.transplantBtn'))}</span>
                </button>
              </div>
              <div id="${idPrefix}ReportOut">${renderReportHtml(lastReport)}</div>
            </div>
          `;
        })()
      : '';

    const wrapClass = compact ? 'avk-subcard' : 'avk-panel';
    const titleTag = compact ? 'h4' : 'h2';
    const titleCls = compact ? 'avk-subhead' : 'avk-panel-title';

    host.innerHTML = `
      <section class="${wrapClass}" id="${idPrefix}Card">
        <div class="avk-panel-head">
          <div>
            <${titleTag} class="${titleCls}">${msym('layers')}<span>${escHtml(t('deconstruct.title'))}</span></${titleTag}>
            <p class="avk-section-desc">${escHtml(t('deconstruct.desc'))}</p>
          </div>
          <div class="avk-seg" role="group">
            <button type="button" class="avk-seg-btn ${modeAvatar ? 'active' : ''}" data-dec-mode="avatar">${escHtml(t('deconstruct.sourceModeAvatar'))}</button>
            <button type="button" class="avk-seg-btn ${!modeAvatar ? 'active' : ''}" data-dec-mode="dir">${escHtml(t('deconstruct.sourceModeDir'))}</button>
          </div>
        </div>

        ${modeAvatar ? `
          <div class="avk-inline-form">
            <select id="${idPrefix}SourceAvatar" aria-label="${escHtml(t('deconstruct.sourceAvatar'))}">
              ${avatars.length ? sourceOptions : `<option value="">${escHtml(t('common.noData'))}</option>`}
            </select>
            <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="${idPrefix}AnalyzeBtn" ${avatars.length ? '' : 'disabled'}>
              ${msym('search')}<span>${escHtml(t('deconstruct.analyzeBtn'))}</span>
            </button>
          </div>
        ` : `
          <div class="avk-stack-sm">
            ${quickPills}
            <div class="avk-inline-form">
              <input type="text" class="avk-mono" id="${idPrefix}SourceDir" value="${escHtml(sourceDir)}" placeholder="C:\\Users\\...\\AppData\\Local\\Google\\Chrome\\User Data" />
              <button type="button" class="avk-btn avk-btn-filled avk-btn-sm" id="${idPrefix}AnalyzeBtn">
                ${msym('search')}<span>${escHtml(t('deconstruct.analyzeBtn'))}</span>
              </button>
            </div>
          </div>
        `}

        ${slicesHtml}
      </section>
    `;

    host.querySelectorAll('[data-dec-mode]').forEach((btn) => {
      btn.addEventListener('click', () => {
        sourceMode = btn.dataset.decMode;
        render();
      });
    });

    host.querySelector(`#${idPrefix}SourceAvatar`)?.addEventListener('change', (e) => {
      sourceAvatarId = e.target.value;
    });
    host.querySelector(`#${idPrefix}SourceDir`)?.addEventListener('input', (e) => {
      sourceDir = e.target.value;
    });
    host.querySelector(`#${idPrefix}TargetAvatar`)?.addEventListener('change', (e) => {
      targetAvatarId = e.target.value;
    });

    host.querySelectorAll('[data-dec-quick-dir]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const pr = discoveredProfiles[Number(btn.dataset.decQuickDir)];
        if (!pr) return;
        sourceDir = pr.profile_dir || '';
        const inp = host.querySelector(`#${idPrefix}SourceDir`);
        if (inp) inp.value = sourceDir;
      });
    });

    const runAnalyze = async () => {
      try {
        const payload = sourceMode === 'avatar'
          ? { avatar_id: sourceAvatarId }
          : { source_dir: sourceDir.trim() };
        if (sourceMode === 'avatar' && !payload.avatar_id) {
          return showToast(t('deconstruct.sourceAvatar'), 'warn');
        }
        if (sourceMode === 'dir' && !payload.source_dir) {
          return showToast(t('deconstruct.sourceDir'), 'warn');
        }
        lastAnalysis = await pumenCall('home.deconstruct', payload);
        lastReport = null;
        render();
      } catch (err) {
        showToast(err.message, 'error');
      }
    };

    host.querySelector(`#${idPrefix}AnalyzeBtn`)?.addEventListener('click', runAnalyze);

    host.querySelector(`#${idPrefix}TransplantBtn`)?.addEventListener('click', async () => {
      const targetId = fixedTargetAvatarId || host.querySelector(`#${idPrefix}TargetAvatar`)?.value || targetAvatarId;
      const slices = [...host.querySelectorAll(`input[name="${idPrefix}_slice"]:checked`)].map((el) => el.value);
      const force = Boolean(host.querySelector(`#${idPrefix}ForceHot`)?.checked);
      if (!targetId) return showToast(t('deconstruct.targetAvatar'), 'warn');
      if (!slices.length) return showToast(t('deconstruct.transplantBtn'), 'warn');

      const params = {
        target_avatar_id: targetId,
        slices,
        force,
      };
      if (sourceMode === 'avatar') params.source_avatar_id = sourceAvatarId;
      else params.source_dir = sourceDir.trim();

      try {
        const rep = await pumenCall('home.transplant', params);
        lastReport = rep;
        const outEl = host.querySelector(`#${idPrefix}ReportOut`);
        const summaryText = t('deconstruct.reportSummary', {
          slices: (rep.copied_slices || []).length,
          files: rep.files_copied ?? 0,
          bytes: formatBytes(rep.bytes_copied || 0),
        });
        if (outEl) {
          outEl.innerHTML = renderReportHtml(rep);
        }
        showToast(summaryText, 'success');
        if (typeof onTransplanted === 'function') onTransplanted(rep);
      } catch (err) {
        showToast(err.message, 'error');
      }
    });
  }

  render();

  return {
    async analyzeExternalDir(dir) {
      sourceMode = 'dir';
      sourceDir = String(dir || '').trim();
      render();
      if (sourceDir) {
        try {
          lastAnalysis = await pumenCall('home.deconstruct', { source_dir: sourceDir });
          render();
          host.scrollIntoView?.({ behavior: 'smooth', block: 'nearest' });
        } catch (err) {
          showToast(err.message, 'error');
        }
      }
    },
  };
}
