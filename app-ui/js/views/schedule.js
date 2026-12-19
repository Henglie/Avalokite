/*
 * views/schedule.js - View 6: 轮回与行迹 (Scheduler & Audit Journal)
 */
import { pumenCall } from '../bridge.js';
import { t } from '../i18n.js';
import { msym } from '../icons.js';
import { escHtml, formatTime, shortTime, showToast, openOverlay } from '../ui-helpers.js';

const filterState = {
  query: '',
  event: '',
};

export async function renderSchedule(container, ctx) {
  container.innerHTML = `<div class="avk-loading">${escHtml(t('common.loading'))}</div>`;

  const [rules, journal, avData] = await Promise.all([
    pumenCall('schedule.list').catch(() => []),
    pumenCall('journal.list', { limit: 150 }).catch(() => []),
    pumenCall('avatar.list').catch(() => ({ avatars: [] })),
  ]);

  const avatars = avData.avatars || [];
  const avMap = new Map(avatars.map((a) => [a.id, a.name]));
  const events = [...new Set(journal.map((j) => j.event).filter(Boolean))].sort();

  const q = filterState.query.trim().toLowerCase();
  const filteredJournal = journal.filter((j) => {
    if (filterState.event && j.event !== filterState.event) return false;
    if (q) {
      const hay = `${j.event} ${j.summary} ${j.detail} ${j.avatar_id || ''}`.toLowerCase();
      if (!hay.includes(q)) return false;
    }
    return true;
  });

  container.innerHTML = `
    <div class="avk-view avk-view-schedule">
      <header class="avk-page-head">
        <div>
          <h1 class="avk-page-title">${msym('schedule')}<span>${escHtml(t('sched.title'))}</span></h1>
          <p class="avk-page-sub">${escHtml(t('sched.subtitle'))}</p>
        </div>
        <div class="avk-head-actions">
          <button type="button" class="avk-btn avk-btn-filled" id="scAddRule">${msym('add')}<span>${escHtml(t('sched.addRule'))}</span></button>
          <button type="button" class="avk-btn avk-btn-tonal" id="scRefresh">${msym('refresh')}<span>${escHtml(t('common.refresh'))}</span></button>
        </div>
      </header>

      <!-- Scheduled Cycle Rules -->
      <section class="avk-panel">
        <h2 class="avk-panel-title">${msym('update')}<span>${escHtml(t('sched.rulesTitle'))} (${rules.length})</span></h2>
        <div class="avk-table-wrap">
          <table class="avk-table">
            <thead>
              <tr>
                <th>Status</th>
                <th>${escHtml(t('sched.ruleName'))}</th>
                <th>${escHtml(t('sched.ruleAvatar'))}</th>
                <th>${escHtml(t('sched.ruleAction'))}</th>
                <th>${escHtml(t('sched.ruleInterval'))}</th>
                <th>Last Run</th>
                <th></th>
              </tr>
            </thead>
            <tbody>
              ${rules.length ? rules.map((r) => `
                <tr>
                  <td>
                    <input type="checkbox" data-toggle-sched="${escHtml(r.id)}" ${r.enabled ? 'checked' : ''} aria-label="${escHtml(r.name)}" />
                  </td>
                  <td><strong>${escHtml(r.name)}</strong></td>
                  <td>${escHtml(avMap.get(r.avatar_id) || r.avatar_id)}</td>
                  <td><span class="avk-chip avk-chip-primary">${escHtml(t(`sched.action.${r.action}`) !== `sched.action.${r.action}` ? t(`sched.action.${r.action}`) : r.action)}</span></td>
                  <td class="avk-mono">${r.interval_minutes} min</td>
                  <td class="avk-mono">${escHtml(shortTime(r.last_run_at))}</td>
                  <td><button type="button" class="avk-btn avk-btn-text avk-btn-danger-text" data-del-sched="${escHtml(r.id)}">${msym('delete')}</button></td>
                </tr>
              `).join('') : `<tr><td colspan="7" class="avk-muted">${escHtml(t('common.noData'))}</td></tr>`}
            </tbody>
          </table>
        </div>
      </section>

      <!-- Audit Journal -->
      <section class="avk-panel">
        <div class="avk-panel-head">
          <h2 class="avk-panel-title">${msym('history')}<span>${escHtml(t('sched.journalTitle'))} (${filteredJournal.length})</span></h2>
          <div class="avk-head-actions">
            <div class="avk-search-field">
              ${msym('search')}
              <input type="search" id="jrSearch" value="${escHtml(filterState.query)}" placeholder="${escHtml(t('sched.journalFilter'))}" />
            </div>
            <select id="jrEventFilter">
              <option value="">${escHtml(t('sched.journalEventAll'))}</option>
              ${events.map((ev) => `<option value="${escHtml(ev)}" ${filterState.event === ev ? 'selected' : ''}>${escHtml(ev)}</option>`).join('')}
            </select>
          </div>
        </div>
        <div class="avk-table-wrap">
          <table class="avk-table">
            <thead><tr><th>Time</th><th>Event</th><th>Avatar</th><th>Summary</th><th>Detail</th></tr></thead>
            <tbody>
              ${filteredJournal.length ? filteredJournal.map((j) => `
                <tr>
                  <td class="avk-mono">${escHtml(formatTime(j.timestamp))}</td>
                  <td><span class="avk-chip avk-chip-event">${escHtml(j.event)}</span></td>
                  <td>${escHtml(j.avatar_id ? (avMap.get(j.avatar_id) || j.avatar_id) : '—')}</td>
                  <td>${escHtml(j.summary)}</td>
                  <td class="avk-mono avk-muted">${escHtml(j.detail || '—')}</td>
                </tr>
              `).join('') : `<tr><td colspan="5" class="avk-muted">${escHtml(t('common.noData'))}</td></tr>`}
            </tbody>
          </table>
        </div>
      </section>
    </div>
  `;

  container.querySelector('#scRefresh')?.addEventListener('click', () => renderSchedule(container, ctx));
  container.querySelector('#scAddRule')?.addEventListener('click', () => openAddScheduleModal(avatars, () => renderSchedule(container, ctx)));

  container.querySelectorAll('[data-toggle-sched]').forEach((chk) => {
    chk.addEventListener('change', async () => {
      const rule = rules.find((r) => r.id === chk.dataset.toggleSched);
      if (!rule) return;
      try {
        await pumenCall('schedule.upsert', { ...rule, enabled: chk.checked });
        showToast(chk.checked ? t('common.enabled') : t('common.disabled'), 'success');
      } catch (err) { showToast(err.message, 'error'); }
    });
  });

  container.querySelectorAll('[data-del-sched]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      await pumenCall('schedule.delete', { id: btn.dataset.delSched }).catch((e) => showToast(e.message, 'error'));
      renderSchedule(container, ctx);
    });
  });

  container.querySelector('#jrSearch')?.addEventListener('input', (e) => {
    filterState.query = e.target.value;
    renderSchedule(container, ctx);
  });
  container.querySelector('#jrEventFilter')?.addEventListener('change', (e) => {
    filterState.event = e.target.value;
    renderSchedule(container, ctx);
  });
}

function openAddScheduleModal(avatars, onSaved) {
  const dlg = openOverlay({
    title: t('sched.addRule'),
    variant: 'modal',
    closeLabel: t('common.close'),
    bodyHtml: `
      <div class="avk-form-grid-2">
        <label class="avk-field avk-span-full"><span>${escHtml(t('sched.ruleName'))}</span><input type="text" id="srName" placeholder="定时快照 / 周期重启" /></label>
        <label class="avk-field">
          <span>${escHtml(t('sched.ruleAvatar'))}</span>
          <select id="srAvatar">
            ${avatars.map((a) => `<option value="${escHtml(a.id)}">${escHtml(a.name)}</option>`).join('')}
          </select>
        </label>
        <label class="avk-field">
          <span>${escHtml(t('sched.ruleAction'))}</span>
          <select id="srAction">
            <option value="snapshot">${escHtml(t('sched.action.snapshot'))}</option>
            <option value="restart">${escHtml(t('sched.action.restart'))}</option>
            <option value="launch">${escHtml(t('sched.action.launch'))}</option>
            <option value="stop">${escHtml(t('sched.action.stop'))}</option>
          </select>
        </label>
        <label class="avk-field"><span>${escHtml(t('sched.ruleInterval'))}</span><input type="number" id="srInterval" min="1" value="60" /></label>
        <label class="avk-toggle-row"><input type="checkbox" id="srEnabled" checked /><span>${escHtml(t('common.enabled'))}</span></label>
      </div>
    `,
    footerHtml: `
      <button type="button" class="avk-btn avk-btn-text" data-sr-cancel>${escHtml(t('common.cancel'))}</button>
      <button type="button" class="avk-btn avk-btn-filled" data-sr-save>${escHtml(t('common.save'))}</button>
    `,
  });

  dlg.footer.querySelector('[data-sr-cancel]')?.addEventListener('click', () => dlg.close());
  dlg.footer.querySelector('[data-sr-save]')?.addEventListener('click', async () => {
    const avatar_id = dlg.body.querySelector('#srAvatar').value;
    if (!avatar_id) return showToast('Select an avatar', 'warn');
    try {
      await pumenCall('schedule.upsert', {
        name: dlg.body.querySelector('#srName').value.trim() || 'Cycle Rule',
        avatar_id,
        action: dlg.body.querySelector('#srAction').value,
        interval_minutes: Math.max(1, Number(dlg.body.querySelector('#srInterval').value) || 60),
        enabled: dlg.body.querySelector('#srEnabled').checked,
      });
      showToast(t('common.save'), 'success');
      dlg.close();
      onSaved();
    } catch (err) { showToast(err.message, 'error'); }
  });
}
