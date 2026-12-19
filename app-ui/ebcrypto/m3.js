/*
 * m3.js - Lightweight Apache-2.0 compliant facade for Avalokite's self-implemented M3 UI.
 * Exposes window.M3UI for continuous corners and basic helpers without bundling non-commercial fonts.
 */
(function initM3Facade(global) {
  'use strict';
  if (global.M3UI) return;

  function setupContinuousCorners(options) {
    const rt = global.__EBCTFContinuousCorners;
    return rt && typeof rt.setupContinuousCorners === 'function'
      ? rt.setupContinuousCorners(options)
      : { mode: 'unavailable', refresh() {}, flush() {}, dispose() {}, stats: () => ({}) };
  }

  function refreshCorners(target) {
    const rt = global.__EBCTFContinuousCorners;
    const inst = rt && typeof rt.setupContinuousCorners === 'function'
      ? rt.setupContinuousCorners()
      : null;
    if (inst && typeof inst.refresh === 'function') inst.refresh(target);
  }

  global.M3UI = Object.freeze({
    version: '0.0.2',
    attribution: 'Self-implemented Material 3 UI',
    setupContinuousCorners,
    refreshCorners,
  });
})(typeof window !== 'undefined' ? window : globalThis);
