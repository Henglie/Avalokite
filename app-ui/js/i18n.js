/*
 * i18n.js - 8-language internationalization engine for Avalokite v0.0.2.
 * Authoritative base: zh. 100% key-symmetric: en.
 * Partial locales (es/fr/de/ja/ko/ru) fall back transparently to zh without faking translated counts.
 */
import zh from './locales/zh.js';
import en from './locales/en.js';
import es from './locales/es.js';
import fr from './locales/fr.js';
import de from './locales/de.js';
import ja from './locales/ja.js';
import ko from './locales/ko.js';
import ru from './locales/ru.js';

export const LOCALE_STORAGE_KEY = 'avk.locale';

export const LOCALES = Object.freeze({
  zh,
  en,
  es,
  fr,
  de,
  ja,
  ko,
  ru,
});

export const LOCALE_META = Object.freeze([
  { code: 'zh', htmlLang: 'zh-CN', dir: 'ltr', nativeName: '简体中文', shortTag: '中' },
  { code: 'en', htmlLang: 'en', dir: 'ltr', nativeName: 'English', shortTag: 'EN' },
  { code: 'es', htmlLang: 'es', dir: 'ltr', nativeName: 'Español', shortTag: 'ES' },
  { code: 'fr', htmlLang: 'fr', dir: 'ltr', nativeName: 'Français', shortTag: 'FR' },
  { code: 'de', htmlLang: 'de', dir: 'ltr', nativeName: 'Deutsch', shortTag: 'DE' },
  { code: 'ja', htmlLang: 'ja', dir: 'ltr', nativeName: '日本語', shortTag: 'JA' },
  { code: 'ko', htmlLang: 'ko', dir: 'ltr', nativeName: '한국어', shortTag: 'KO' },
  { code: 'ru', htmlLang: 'ru', dir: 'ltr', nativeName: 'Русский', shortTag: 'RU' },
]);

export const SUPPORTED_LOCALES = Object.freeze(LOCALE_META.map((m) => m.code));

const BASE_KEYS = Object.freeze(Object.keys(zh));
const listeners = new Set();
let currentLocale = 'zh';

function detectInitialLocale() {
  try {
    const saved = window.localStorage.getItem(LOCALE_STORAGE_KEY);
    if (saved && LOCALES[saved]) return saved;
  } catch {
    // Ignore storage errors.
  }
  const nav = (typeof navigator !== 'undefined' && navigator.language) ? navigator.language.toLowerCase() : 'zh';
  const short = nav.split('-')[0];
  return LOCALES[short] ? short : 'zh';
}

function syncHtmlAttributes(code) {
  if (typeof document === 'undefined') return;
  const meta = LOCALE_META.find((m) => m.code === code) || LOCALE_META[0];
  document.documentElement.setAttribute('lang', meta.htmlLang);
  document.documentElement.setAttribute('dir', meta.dir);
}

export function initLocale() {
  currentLocale = detectInitialLocale();
  syncHtmlAttributes(currentLocale);
  return currentLocale;
}

export function getLocale() {
  return currentLocale;
}

export function getLocaleMeta(code = currentLocale) {
  return LOCALE_META.find((m) => m.code === code) || LOCALE_META[0];
}

export function setLocale(code) {
  const next = LOCALES[code] ? code : 'zh';
  currentLocale = next;
  try {
    window.localStorage.setItem(LOCALE_STORAGE_KEY, next);
  } catch {
    // Ignore storage errors.
  }
  syncHtmlAttributes(next);
  for (const fn of listeners) {
    try {
      fn(next);
    } catch {
      // Isolate listener errors.
    }
  }
}

export function onLocaleChange(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/**
 * Translate a key with optional {var} interpolation.
 * Falls back strictly to zh if missing in currentLocale.
 */
export function t(key, vars = null) {
  const dict = LOCALES[currentLocale] || zh;
  let raw = Object.prototype.hasOwnProperty.call(dict, key) && typeof dict[key] === 'string' && dict[key].length > 0
    ? dict[key]
    : (Object.prototype.hasOwnProperty.call(zh, key) ? zh[key] : key);
  if (vars && typeof vars === 'object') {
    for (const [k, v] of Object.entries(vars)) {
      raw = raw.replaceAll(`{${k}}`, String(v ?? ''));
    }
  }
  return raw;
}

/**
 * Return honest translation coverage metrics for a locale.
 * Never counts zh fallback entries as translated!
 */
export function getTranslationCoverage(locale = currentLocale) {
  const dict = LOCALES[locale] || {};
  const total = BASE_KEYS.length;
  let translated = 0;
  for (const key of BASE_KEYS) {
    if (
      Object.prototype.hasOwnProperty.call(dict, key) &&
      typeof dict[key] === 'string' &&
      dict[key].trim().length > 0
    ) {
      translated += 1;
    }
  }
  const fallback = total - translated;
  const percent = total > 0 ? Math.round((translated / total) * 100) : 100;
  return {
    locale,
    total,
    translated,
    fallback,
    percent,
    complete: fallback === 0,
  };
}
