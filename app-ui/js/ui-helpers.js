/*
 * ui-helpers.js - Shared DOM escaping, toast notifications, accessible modal/drawer lifecycle,
 * clipboard helper, and formatting utilities. Zero emoji; uses monochrome geometric glyphs or Material Symbols.
 */
import { msym } from './icons.js';

export function escHtml(value) {
  return String(value ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

export function formatBytes(bytes) {
  const n = Number(bytes) || 0;
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MB`;
  return `${(n / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function formatTime(iso) {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return String(iso);
  const pad = (v) => String(v).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

export function shortTime(iso) {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return String(iso);
  const pad = (v) => String(v).padStart(2, '0');
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

/* ───────────────────────── Toast Notifications ───────────────────────── */

let toastHost = null;

function ensureToastHost() {
  if (toastHost && toastHost.isConnected) return toastHost;
  toastHost = document.createElement('div');
  toastHost.className = 'avk-toast-host';
  toastHost.setAttribute('aria-live', 'polite');
  toastHost.setAttribute('aria-atomic', 'false');
  document.body.appendChild(toastHost);
  return toastHost;
}

export function showToast(message, kind = 'info', durationMs = 3200) {
  const host = ensureToastHost();
  const el = document.createElement('div');
  el.className = `avk-toast avk-toast-${kind}`;
  const iconName =
    kind === 'success' ? 'check_circle' : kind === 'error' ? 'cancel' : kind === 'warn' ? 'warning' : 'info';
  el.innerHTML = `${msym(iconName)}<span class="avk-toast-text">${escHtml(message)}</span>`;
  host.appendChild(el);
  requestAnimationFrame(() => el.classList.add('show'));
  const remove = () => {
    el.classList.remove('show');
    setTimeout(() => el.remove(), 200);
  };
  const timer = setTimeout(remove, durationMs);
  el.addEventListener('click', () => {
    clearTimeout(timer);
    remove();
  });
}

/* ───────────────────────── Clipboard Helper ───────────────────────── */

export async function copyText(text, successMsg) {
  const str = String(text ?? '');
  try {
    if (navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
      await navigator.clipboard.writeText(str);
    } else {
      const ta = document.createElement('textarea');
      ta.value = str;
      ta.setAttribute('readonly', '');
      ta.style.position = 'fixed';
      ta.style.opacity = '0';
      document.body.appendChild(ta);
      ta.select();
      document.execCommand('copy');
      ta.remove();
    }
    if (successMsg) showToast(successMsg, 'success');
    return true;
  } catch {
    showToast('Copy failed', 'error');
    return false;
  }
}

/* ───────────────────────── Local File Download Helpers ───────────────────────── */

export function downloadFile(filename, content, mimeType = 'application/octet-stream') {
  const blob = content instanceof Blob ? content : new Blob([content], { type: mimeType });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  a.style.display = 'none';
  document.body.appendChild(a);
  a.click();
  setTimeout(() => {
    a.remove();
    URL.revokeObjectURL(url);
  }, 100);
}

export function downloadBase64File(filename, base64, mimeType = 'application/pdf') {
  const clean = String(base64 || '').replace(/\s+/g, '');
  const bin = atob(clean);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) {
    bytes[i] = bin.charCodeAt(i);
  }
  downloadFile(filename, new Blob([bytes], { type: mimeType }), mimeType);
}

/* ───────────────────────── Accessible Overlay / Modal / Drawer ───────────────────────── */

const overlayStack = [];

function focusablesIn(container) {
  return [...container.querySelectorAll(
    'a[href], button:not([disabled]), input:not([disabled]):not([type="hidden"]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])'
  )].filter((el) => el.offsetParent !== null || el === document.activeElement);
}

/**
 * Open a modal dialog or side drawer with focus trap, Esc dismissal, and focus restoration.
 * Returns { close, overlay, panel, body }.
 */
export function openOverlay({
  title = '',
  subtitle = '',
  variant = 'modal', // 'modal' | 'modal-lg' | 'drawer'
  bodyHtml = '',
  footerHtml = '',
  closeLabel = 'Close',
  onClose = null,
} = {}) {
  const prevFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;

  const isDrawer = variant === 'drawer';

  const backdrop = document.createElement('div');
  backdrop.className = `avk-overlay avk-overlay-${variant} avk-modal-backdrop`;
  backdrop.setAttribute('role', 'presentation');

  const panel = document.createElement('div');
  panel.className = `avk-dialog avk-dialog-${variant} ${isDrawer ? 'avk-drawer' : 'avk-modal'}`;
  panel.setAttribute('role', 'dialog');
  panel.setAttribute('aria-modal', 'true');
  const titleId = `avk-dlg-title-${Date.now()}-${Math.floor(Math.random() * 1000)}`;
  panel.setAttribute('aria-labelledby', titleId);
  panel.tabIndex = -1;

  panel.innerHTML = `
    <div class="avk-dialog-head">
      <div class="avk-dialog-title-wrap">
        <h2 class="avk-dialog-title" id="${titleId}">${escHtml(title)}</h2>
        ${subtitle ? `<p class="avk-dialog-sub">${escHtml(subtitle)}</p>` : ''}
      </div>
      <button type="button" class="icon-btn avk-dialog-close" data-avk-close aria-label="${escHtml(closeLabel)}" title="${escHtml(closeLabel)}">
        ${msym('close')}
      </button>
    </div>
    <div class="avk-dialog-body avk-modal-body">${bodyHtml}</div>
    ${footerHtml ? `<div class="avk-dialog-foot">${footerHtml}</div>` : ''}
  `;

  backdrop.appendChild(panel);
  document.body.appendChild(backdrop);

  let closed = false;

  const onKeyDown = (ev) => {
    if (overlayStack[overlayStack.length - 1] !== handle) return;
    if (ev.key === 'Escape') {
      ev.preventDefault();
      close();
      return;
    }
    if (ev.key === 'Tab') {
      const items = focusablesIn(panel);
      if (!items.length) return;
      const first = items[0];
      const last = items[items.length - 1];
      if (ev.shiftKey && document.activeElement === first) {
        ev.preventDefault();
        last.focus();
      } else if (!ev.shiftKey && document.activeElement === last) {
        ev.preventDefault();
        first.focus();
      }
    }
  };

  function close() {
    if (closed) return;
    closed = true;
    const idx = overlayStack.indexOf(handle);
    if (idx >= 0) overlayStack.splice(idx, 1);
    document.removeEventListener('keydown', onKeyDown);
    backdrop.classList.remove('open');
    const finish = () => {
      backdrop.remove();
      if (prevFocus && prevFocus.isConnected) {
        try {
          prevFocus.focus();
        } catch {
          // Ignore focus errors if detached.
        }
      }
      if (typeof onClose === 'function') onClose();
    };
    if (document.documentElement.classList.contains('reduce-motion')) {
      finish();
    } else {
      setTimeout(finish, 160);
    }
  }

  backdrop.addEventListener('click', (ev) => {
    if (ev.target === backdrop) close();
  });
  panel.querySelector('[data-avk-close]')?.addEventListener('click', close);
  document.addEventListener('keydown', onKeyDown);

  const handle = {
    close,
    overlay: backdrop,
    panel,
    body: panel.querySelector('.avk-dialog-body'),
    footer: panel.querySelector('.avk-dialog-foot'),
  };
  overlayStack.push(handle);

  requestAnimationFrame(() => {
    backdrop.classList.add('open');
    const items = focusablesIn(panel);
    (items[0] || panel).focus();
  });

  return handle;
}

/** Accessible M3 confirm dialog returning Promise<boolean>. */
export function confirmDialog({
  title,
  message,
  confirmText = 'Confirm',
  cancelText = 'Cancel',
  danger = false,
}) {
  return new Promise((resolve) => {
    let settled = false;
    const done = (val) => {
      if (settled) return;
      settled = true;
      resolve(val);
    };
    const dlg = openOverlay({
      title,
      variant: 'modal',
      bodyHtml: `<p class="avk-confirm-msg">${escHtml(message)}</p>`,
      footerHtml: `
        <button type="button" class="avk-btn avk-btn-text" data-confirm-no>${escHtml(cancelText)}</button>
        <button type="button" class="avk-btn ${danger ? 'avk-btn-danger' : 'avk-btn-filled'}" data-confirm-yes>${escHtml(confirmText)}</button>
      `,
      onClose: () => done(false),
    });
    dlg.footer.querySelector('[data-confirm-no]')?.addEventListener('click', () => {
      done(false);
      dlg.close();
    });
    dlg.footer.querySelector('[data-confirm-yes]')?.addEventListener('click', () => {
      done(true);
      dlg.close();
    });
  });
}
