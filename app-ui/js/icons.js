/*
 * icons.js - Avalokite icon helper wrapping Apache-2.0 Material Symbols Rounded 400 inline SVGs.
 * Zero emoji; all UI icons use official viewBox="0 -960 960 960" paths from ebcrypto/src/ui/icons.js.
 */
import { icon as rawIcon, ICON_NAMES as BASE_ICON_NAMES } from '../ebcrypto/src/ui/icons.js';

const EXTRA_VIEW_BOX = '0 -960 960 960';

// Material Symbols Rounded 400 (Apache-2.0) frameless window control icons.
const EXTRA_ICON_PATHS = {
  minimize:
    'M240-440q-17 0-28.5-11.5T200-480q0-17 11.5-28.5T240-520h480q17 0 28.5 11.5T760-480q0 17-11.5 28.5T720-440H240Z',
  maximize:
    'M240-160q-33 0-56.5-23.5T160-240v-480q0-33 23.5-56.5T240-800h480q33 0 56.5 23.5T800-720v480q0 33-23.5 56.5T720-160H240Zm0-80h480v-480H240v480Z',
  restore:
    'M240-160q-33 0-56.5-23.5T160-240v-380q0-33 23.5-56.5T240-700h380q33 0 56.5 23.5T700-620v380q0 33-23.5 56.5T620-160H240Zm0-76h380v-388H240v388Zm546-66q-16 0-27-11t-11-27v-408H340q-16 0-27-11t-11-27q0-16 11-27t27-11h404q33 0 56.5 23.5T824-744v404q0 16-11 27t-27 11Z',
};

export const ICON_NAMES = [...new Set([...BASE_ICON_NAMES, ...Object.keys(EXTRA_ICON_PATHS)])];

/** Return inline SVG string for an official Material Symbols Rounded 400 icon. */
export function iconSvg(name) {
  const extra = EXTRA_ICON_PATHS[name];
  if (extra) {
    return `<svg class="ico" viewBox="${EXTRA_VIEW_BOX}" width="1em" height="1em" fill="currentColor" aria-hidden="true"><path d="${extra}"/></svg>`;
  }
  return rawIcon(name);
}

/** Return wrapped <span class="msym" aria-hidden="true">...</span> markup. */
export function msym(name, extraClass = '') {
  const cls = extraClass ? `msym ${extraClass}` : 'msym';
  return `<span class="${cls}" aria-hidden="true">${iconSvg(name)}</span>`;
}

/**
 * Avalokite Three-Petal Lotus brand emblem (matching res/avalokite.ico silhouette).
 * Pure geometric vector using currentColor so it adapts seamlessly to Yangliu-Qing & all M3 palettes.
 */
export function lotusLogoSvg(size = 28) {
  return `<svg class="avk-lotus-svg" width="${size}" height="${size}" viewBox="0 0 64 64" fill="none" xmlns="http://www.w3.org/2000/svg" aria-hidden="true">
  <rect x="4" y="4" width="56" height="56" rx="16" fill="var(--primary-container)"/>
  <path d="M32 13C26.2 21.5 24 30.2 26.8 39.2C28.4 44.3 30.4 47.4 32 49C33.6 47.4 35.6 44.3 37.2 39.2C40 30.2 37.8 21.5 32 13Z" fill="var(--primary)"/>
  <path d="M14.5 27.5C15.8 36.8 20.6 43.8 29.2 47.5C27.2 42.3 25.8 36.2 25.4 30.4C22.4 27.8 18.6 26.8 14.5 27.5Z" fill="var(--primary)" opacity="0.82"/>
  <path d="M49.5 27.5C48.2 36.8 43.4 43.8 34.8 47.5C36.8 42.3 38.2 36.2 38.6 30.4C41.6 27.8 45.4 26.8 49.5 27.5Z" fill="var(--primary)" opacity="0.82"/>
  <circle cx="32" cy="51.5" r="2.6" fill="var(--on-primary-container)" opacity="0.72"/>
</svg>`;
}
