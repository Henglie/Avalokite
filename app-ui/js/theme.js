/*
 * theme.js - Material 3 Dynamic Color, Appearance (System/Light/Dark), and Motion preferences.
 * Default seed: Yangliu-Qing (#5A7052).
 * Persists strictly under avk.* localStorage keys.
 */
import {
  applyAccent,
  enableHctEngine,
  buildTonalPalette,
} from '../ebcrypto/src/ui/dynamicColor.js';

export const STORAGE_KEYS = Object.freeze({
  appearance: 'avk.appearance',
  accent: 'avk.accent',
  motion: 'avk.motion',
});

export const DEFAULT_SEED = '#5A7052';

export const AVK_ACCENT_PRESETS = Object.freeze([
  { id: 'yangliu', seed: '#5A7052', nameKey: 'theme.preset.yangliu', fallbackName: '杨柳青' },
  { id: 'indigo', seed: '#36618E', nameKey: 'theme.preset.indigo', fallbackName: '靛蓝' },
  { id: 'brick', seed: '#b0503f', nameKey: 'theme.preset.brick', fallbackName: '砖红' },
  { id: 'teal', seed: '#00696d', nameKey: 'theme.preset.teal', fallbackName: '松石青' },
  { id: 'purple', seed: '#6750a4', nameKey: 'theme.preset.purple', fallbackName: '雅致紫' },
  { id: 'amber', seed: '#8a5100', nameKey: 'theme.preset.amber', fallbackName: '琥珀橙' },
  { id: 'crimson', seed: '#a83b62', nameKey: 'theme.preset.crimson', fallbackName: '绯红粉' },
]);

const listeners = new Set();
let hctActive = false;
let initialized = false;
let darkQuery = null;
let motionQuery = null;

function readStorage(key, fallback = null) {
  try {
    const v = window.localStorage.getItem(key);
    return v == null ? fallback : v;
  } catch {
    return fallback;
  }
}

function writeStorage(key, value) {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    // Ignore restricted storage environments.
  }
}

export function normalizeHex(hex) {
  if (typeof hex !== 'string') return null;
  let h = hex.trim();
  if (!h.startsWith('#')) h = '#' + h;
  if (/^#[0-9a-fA-F]{3}$/.test(h)) {
    h = '#' + h[1] + h[1] + h[2] + h[2] + h[3] + h[3];
  }
  if (!/^#[0-9a-fA-F]{6}$/.test(h)) return null;
  return h.toUpperCase();
}

export function getAppearance() {
  const saved = readStorage(STORAGE_KEYS.appearance, 'system');
  return saved === 'light' || saved === 'dark' || saved === 'system' ? saved : 'system';
}

export function resolveTheme(appearance = getAppearance()) {
  if (appearance === 'light' || appearance === 'dark') return appearance;
  const prefersDark =
    typeof window !== 'undefined' &&
    window.matchMedia &&
    window.matchMedia('(prefers-color-scheme: dark)').matches;
  return prefersDark ? 'dark' : 'light';
}

export function getAccentSeed() {
  const saved = readStorage(STORAGE_KEYS.accent, DEFAULT_SEED);
  return normalizeHex(saved) || DEFAULT_SEED;
}

export function getMotionPreference() {
  const saved = readStorage(STORAGE_KEYS.motion, '');
  if (saved === 'normal' || saved === 'reduced') return saved;
  const prefersReduced =
    typeof window !== 'undefined' &&
    window.matchMedia &&
    window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  return prefersReduced ? 'reduced' : 'normal';
}

export function isHctActive() {
  return hctActive;
}

function applyAllDom() {
  const root = document.documentElement;
  const appearance = getAppearance();
  const resolved = resolveTheme(appearance);
  const seed = getAccentSeed();
  const motion = getMotionPreference();

  root.setAttribute('data-theme', resolved);
  root.setAttribute('data-appearance', appearance);
  root.setAttribute('data-accent', seed);
  root.setAttribute('data-motion', motion);
  root.classList.toggle('reduce-motion', motion === 'reduced');
  root.style.setProperty('--motion-scale', motion === 'reduced' ? '0' : '1');

  const dark = resolved === 'dark';
  const palette = applyAccent(seed, { dark });

  // Derive subtle secondary / tonal surface tokens so cards and hero gradients stay harmonious.
  root.style.setProperty(
    '--avk-hero-wash',
    dark
      ? `linear-gradient(135deg, color-mix(in srgb, ${palette[30]} 46%, var(--surface-2)) 0%, var(--surface-1) 68%)`
      : `linear-gradient(135deg, color-mix(in srgb, ${palette[90]} 54%, var(--surface-1)) 0%, var(--surface) 72%)`
  );

  // Ask continuous corners runtime to refresh painted surfaces after palette/theme change.
  const cc = window.__EBCTFContinuousCorners;
  if (cc && typeof cc.setupContinuousCorners === 'function') {
    const inst = cc.setupContinuousCorners();
    if (inst && typeof inst.refresh === 'function') {
      inst.refresh(document.body || root);
    }
  }

  emitChange({ appearance, resolved, seed, motion, hctActive });
}

function emitChange(state) {
  for (const fn of listeners) {
    try {
      fn(state);
    } catch {
      // Isolate listener errors.
    }
  }
}

export function onThemeChange(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

export function setAppearance(mode) {
  const next = mode === 'light' || mode === 'dark' || mode === 'system' ? mode : 'system';
  writeStorage(STORAGE_KEYS.appearance, next);
  applyAllDom();
}

export function cycleAppearance() {
  const cur = getAppearance();
  const sysResolved = resolveTheme('system');
  const order = sysResolved === 'light'
    ? ['system', 'dark', 'light']
    : ['system', 'light', 'dark'];
  const idx = order.indexOf(cur);
  setAppearance(order[(idx + 1) % order.length]);
}

export function setAccentSeed(hex) {
  const norm = normalizeHex(hex);
  if (!norm) return false;
  writeStorage(STORAGE_KEYS.accent, norm);
  applyAllDom();
  return true;
}

export function resetAccentToDefault() {
  writeStorage(STORAGE_KEYS.accent, DEFAULT_SEED);
  applyAllDom();
}

export function setMotionPreference(mode) {
  const next = mode === 'reduced' ? 'reduced' : 'normal';
  writeStorage(STORAGE_KEYS.motion, next);
  applyAllDom();
}

export function getThemeState() {
  const appearance = getAppearance();
  return {
    appearance,
    resolved: resolveTheme(appearance),
    seed: getAccentSeed(),
    motion: getMotionPreference(),
    hctActive,
    palette: buildTonalPalette(getAccentSeed()),
  };
}

export async function initTheme() {
  if (!initialized && typeof window !== 'undefined' && window.matchMedia) {
    initialized = true;
    darkQuery = window.matchMedia('(prefers-color-scheme: dark)');
    motionQuery = window.matchMedia('(prefers-reduced-motion: reduce)');
    const onSystemDark = () => {
      if (getAppearance() === 'system') applyAllDom();
    };
    const onSystemMotion = () => {
      if (!readStorage(STORAGE_KEYS.motion, '')) applyAllDom();
    };
    if (typeof darkQuery.addEventListener === 'function') {
      darkQuery.addEventListener('change', onSystemDark);
    }
    if (typeof motionQuery.addEventListener === 'function') {
      motionQuery.addEventListener('change', onSystemMotion);
    }
  }

  // Immediate first-paint application with built-in tonal engine.
  applyAllDom();

  // Upgrade to exact Apache-2.0 material-color-utilities HCT engine asynchronously.
  const ok = await enableHctEngine();
  if (ok) {
    hctActive = true;
    applyAllDom();
  }
  return getThemeState();
}
