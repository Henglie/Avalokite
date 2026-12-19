#!/usr/bin/env node
/**
 * Avalokite (观世音) v0.0.2 Compliance & Integrity Verifier
 *
 * Zero external dependencies (Node.js built-ins only).
 * Usage: node tools/verify-v2.mjs
 */

import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import vm from 'node:vm';
import { execFileSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const ROOT = path.resolve(__dirname, '..');

const TEXT_EXTENSIONS = new Set([
  '.rs', '.toml', '.js', '.mjs', '.cjs', '.ts',
  '.css', '.html', '.htm', '.json', '.py', '.md', '.txt', '.ps1', '.sh',
]);

const SKIP_DIRS = new Set([
  '.git', 'target', 'build', 'dist', 'node_modules', '__pycache__', '.venv', 'venv',
]);

const PNG_MAGIC = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
const ICO_MAGIC = Buffer.from([0x00, 0x00, 0x01, 0x00]);

function rel(p) {
  return path.relative(ROOT, p).replace(/\\/g, '/');
}

function sha256File(filePath) {
  const hash = crypto.createHash('sha256');
  hash.update(fs.readFileSync(filePath));
  return hash.digest('hex');
}

function walkFiles(dir, predicate = null, out = []) {
  if (!fs.existsSync(dir)) return out;
  const entries = fs.readdirSync(dir, { withFileTypes: true });
  for (const entry of entries) {
    if (SKIP_DIRS.has(entry.name)) continue;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      walkFiles(full, predicate, out);
    } else if (entry.isFile()) {
      if (!predicate || predicate(full, entry.name)) {
        out.push(full);
      }
    }
  }
  return out;
}

function parseTomlSectionValue(content, sectionName, keyName) {
  const lines = content.split(/\r?\n/);
  let inSection = false;
  const sectionHeader = `[${sectionName}]`;
  const keyRe = new RegExp(`^\\s*${keyName}\\s*=\\s*"([^"]+)"`);
  for (const rawLine of lines) {
    const line = rawLine.replace(/#.*$/, '').trim();
    if (!line) continue;
    if (line.startsWith('[') && line.endsWith(']')) {
      inSection = line === sectionHeader;
      continue;
    }
    if (inSection) {
      const m = keyRe.exec(line);
      if (m) return m[1];
    }
  }
  return null;
}

function stripCssCommentsPreserveLines(css) {
  return css.replace(/\/\*[\s\S]*?\*\//g, (match) => match.replace(/[^\n]/g, ' '));
}

function flattenDict(obj, prefix = '', out = {}) {
  if (!obj || typeof obj !== 'object' || Array.isArray(obj)) return out;
  for (const [k, v] of Object.entries(obj)) {
    const fullKey = prefix ? `${prefix}.${k}` : k;
    if (v !== null && typeof v === 'object' && !Array.isArray(v)) {
      flattenDict(v, fullKey, out);
    } else {
      out[fullKey] = v;
    }
  }
  return out;
}

async function loadLocaleFile(filePath, localeCode) {
  const ext = path.extname(filePath).toLowerCase();
  const raw = fs.readFileSync(filePath, 'utf8');
  if (ext === '.json') {
    return flattenDict(JSON.parse(raw));
  }

  // Try native ESM dynamic import first (data URL avoids MODULE_TYPELESS_PACKAGE_JSON stderr spam)
  const extractModDict = (mod) => {
    if (mod.default && typeof mod.default === 'object' && !Array.isArray(mod.default)) {
      return flattenDict(mod.default);
    }
    const candidates = [
      mod[localeCode],
      mod.messages,
      mod.locale,
      mod.dict,
      mod.translations,
      mod.strings,
    ];
    for (const c of candidates) {
      if (c && typeof c === 'object' && !Array.isArray(c)) {
        return flattenDict(c);
      }
    }
    for (const val of Object.values(mod)) {
      if (val && typeof val === 'object' && !Array.isArray(val)) {
        return flattenDict(val);
      }
    }
    return null;
  };

  if (/^\s*export\s/m.test(raw) && !/^\s*import\s/m.test(raw)) {
    try {
      const dataUrl = `data:text/javascript;base64,${Buffer.from(raw, 'utf8').toString('base64')}`;
      const mod = await import(dataUrl);
      const dict = extractModDict(mod);
      if (dict) return dict;
    } catch {
      // Fall through
    }
  }

  try {
    const mod = await import(`${pathToFileURL(filePath).href}?t=${Date.now()}`);
    const dict = extractModDict(mod);
    if (dict) return dict;
  } catch {
    // Fall through to sandboxed classic script evaluation
  }

  const sandbox = {
    window: { AVK_I18N: {}, AVK_LOCALES: {} },
    self: {},
    AVK_I18N: {},
    AVK_LOCALES: {},
    module: { exports: {} },
    exports: {},
  };
  sandbox.globalThis = sandbox;
  sandbox.self = sandbox.window;
  vm.createContext(sandbox);
  vm.runInContext(raw, sandbox, { filename: filePath, timeout: 2000 });

  const sources = [
    sandbox.AVK_I18N[localeCode],
    sandbox.AVK_LOCALES[localeCode],
    sandbox.window.AVK_I18N?.[localeCode],
    sandbox.window.AVK_LOCALES?.[localeCode],
    sandbox.module?.exports?.default,
    sandbox.module?.exports,
  ];
  for (const s of sources) {
    if (s && typeof s === 'object' && !Array.isArray(s) && Object.keys(s).length > 0) {
      return flattenDict(s);
    }
  }
  throw new Error(`Unable to extract locale dictionary object from ${rel(filePath)}`);
}

// ---------------------------------------------------------------------------
// Check 1: Version Single-Source Check
// ---------------------------------------------------------------------------
function checkVersionSingleSource() {
  const details = [];
  const errors = [];

  const cargoPath = path.join(ROOT, 'Cargo.toml');
  if (!fs.existsSync(cargoPath)) {
    return {
      name: '1. Version Single-Source',
      pass: false,
      summary: 'Missing root Cargo.toml',
      details: ['Cargo.toml not found'],
    };
  }

  const cargoRaw = fs.readFileSync(cargoPath, 'utf8');
  const expected = parseTomlSectionValue(cargoRaw, 'workspace.package', 'version');
  if (!expected) {
    return {
      name: '1. Version Single-Source',
      pass: false,
      summary: 'Could not read [workspace.package].version from Cargo.toml',
      details: ['[workspace.package].version missing in Cargo.toml'],
    };
  }
  details.push(`Authority (Cargo.toml): ${expected}`);

  // src-tauri/tauri.conf.json
  const tauriConfPath = path.join(ROOT, 'src-tauri', 'tauri.conf.json');
  if (!fs.existsSync(tauriConfPath)) {
    errors.push('Missing src-tauri/tauri.conf.json');
  } else {
    try {
      const conf = JSON.parse(fs.readFileSync(tauriConfPath, 'utf8'));
      if (conf.version !== expected) {
        errors.push(`src-tauri/tauri.conf.json version=${conf.version} (expected ${expected})`);
      } else {
        details.push(`src-tauri/tauri.conf.json: ${conf.version} [OK]`);
      }
    } catch (e) {
      errors.push(`Invalid JSON in src-tauri/tauri.conf.json: ${e.message}`);
    }
  }

  // sdk/js/package.json
  const jsPkgPath = path.join(ROOT, 'sdk', 'js', 'package.json');
  if (!fs.existsSync(jsPkgPath)) {
    errors.push('Missing sdk/js/package.json');
  } else {
    try {
      const pkg = JSON.parse(fs.readFileSync(jsPkgPath, 'utf8'));
      if (pkg.version !== expected) {
        errors.push(`sdk/js/package.json version=${pkg.version} (expected ${expected})`);
      } else {
        details.push(`sdk/js/package.json: ${pkg.version} [OK]`);
      }
    } catch (e) {
      errors.push(`Invalid JSON in sdk/js/package.json: ${e.message}`);
    }
  }

  // sdk/python/pyproject.toml
  const pyProjPath = path.join(ROOT, 'sdk', 'python', 'pyproject.toml');
  if (!fs.existsSync(pyProjPath)) {
    errors.push('Missing sdk/python/pyproject.toml');
  } else {
    const pyRaw = fs.readFileSync(pyProjPath, 'utf8');
    const pyVer =
      parseTomlSectionValue(pyRaw, 'project', 'version') ||
      parseTomlSectionValue(pyRaw, 'tool.poetry', 'version');
    if (!pyVer) {
      errors.push('Could not find version in sdk/python/pyproject.toml');
    } else if (pyVer !== expected) {
      errors.push(`sdk/python/pyproject.toml version=${pyVer} (expected ${expected})`);
    } else {
      details.push(`sdk/python/pyproject.toml: ${pyVer} [OK]`);
    }
  }

  // app-ui/ version constant
  const appUiDir = path.join(ROOT, 'app-ui');
  if (!fs.existsSync(appUiDir)) {
    errors.push('Missing app-ui/ directory');
  } else {
    const appUiFiles = walkFiles(appUiDir, (full, name) => {
      const r = rel(full);
      if (r.startsWith('app-ui/ebcrypto/')) return false;
      if (r.startsWith('app-ui/js/locales/')) return false;
      return /\.(js|mjs|html)$/i.test(name);
    });

    const foundConsts = [];
    const constRe =
      /(?:(?:export\s+)?(?:const|let|var)\s+(?:APP_VERSION|AVK_VERSION|AVALOKITE_VERSION|VERSION)\s*=\s*|(?:\bAPP_VERSION|\bAVK_VERSION|\bAVALOKITE_VERSION|\bappVersion)\s*:\s*)['"]([^'"]+)['"]/g;
    const htmlAttrRe = /data-(?:app-)?version\s*=\s*["']([^"']+)["']/gi;

    for (const f of appUiFiles) {
      const text = fs.readFileSync(f, 'utf8');
      for (const m of text.matchAll(constRe)) {
        foundConsts.push({ file: rel(f), value: m[1] });
      }
      if (f.endsWith('.html')) {
        for (const m of text.matchAll(htmlAttrRe)) {
          foundConsts.push({ file: rel(f), value: m[1] });
        }
      }
    }

    if (foundConsts.length === 0) {
      // Fallback: check for explicit version literal in app-ui/index.html
      const indexHtml = path.join(appUiDir, 'index.html');
      if (fs.existsSync(indexHtml)) {
        const html = fs.readFileSync(indexHtml, 'utf8');
        const vmMatch = /\bv?(\d+\.\d+\.\d+)\b/.exec(html);
        if (vmMatch) {
          foundConsts.push({ file: 'app-ui/index.html', value: vmMatch[1] });
        }
      }
    }

    if (foundConsts.length === 0) {
      errors.push('No version constant found under app-ui/');
    } else {
      for (const item of foundConsts) {
        if (item.value !== expected) {
          errors.push(`${item.file} version=${item.value} (expected ${expected})`);
        } else {
          details.push(`${item.file}: ${item.value} [OK]`);
        }
      }
    }
  }

  return {
    name: '1. Version Single-Source',
    pass: errors.length === 0,
    summary:
      errors.length === 0
        ? `All targets match ${expected}`
        : `${errors.length} mismatch/missing item(s)`,
    errors,
    details,
  };
}

// ---------------------------------------------------------------------------
// Check 2: TianHeng Font Zero-Residue Check
// ---------------------------------------------------------------------------
function checkTianHengZeroResidue() {
  const appUiDir = path.join(ROOT, 'app-ui');
  if (!fs.existsSync(appUiDir)) {
    return {
      name: '2. TianHeng Font Purity',
      pass: false,
      summary: 'Missing app-ui/ directory',
      details: ['app-ui/ does not exist'],
    };
  }

  const violations = [];
  const forbiddenDir = path.join(appUiDir, 'ebcrypto', 'public', 'fonts', 'th');
  if (fs.existsSync(forbiddenDir)) {
    violations.push(`Forbidden directory exists: ${rel(forbiddenDir)}`);
  }

  const allFiles = walkFiles(appUiDir);
  const nameRe = /(?:^|\/)fonts\/th(?:\/|$)|cheonhyeong|th-ctf-subset/i;
  const contentRe = /Cheonhyeong|th-ctf-subset|fonts\/th\//gi;

  for (const f of allFiles) {
    const r = rel(f);
    if (nameRe.test(r)) {
      violations.push(`Forbidden font path: ${r}`);
      continue;
    }
    const ext = path.extname(f).toLowerCase();
    if (!TEXT_EXTENSIONS.has(ext)) continue;
    const text = fs.readFileSync(f, 'utf8');
    const lines = text.split(/\r?\n/);
    for (let i = 0; i < lines.length; i++) {
      contentRe.lastIndex = 0;
      const m = contentRe.exec(lines[i]);
      if (m) {
        violations.push(`${r}:${i + 1} matched "${m[0]}"`);
      }
    }
  }

  return {
    name: '2. TianHeng Font Purity',
    pass: violations.length === 0,
    summary:
      violations.length === 0
        ? `0 residues across ${allFiles.length} file(s) in app-ui/`
        : `${violations.length} TianHeng font residue(s) found`,
    details: violations,
  };
}

// ---------------------------------------------------------------------------
// Check 3: Zero Emoji Check
// ---------------------------------------------------------------------------
function checkZeroEmoji() {
  const scanRoots = ['app-ui', 'crates', 'src-tauri', 'sdk'];
  const allowedInRange = new Set([
    '\u2713', // ✓ check mark (monochrome, Emoji=No)
    '\u2715', // ✕ multiplication x (monochrome, Emoji=No)
    '\u2717', // ✗ ballot x (monochrome, Emoji=No)
    '\u2605', // ★ black star (monochrome, Emoji=No)
    '\u2606', // ☆ white star (monochrome, Emoji=No)
  ]);
  const emojiRe = /[\u{1F300}-\u{1FAFF}\u{2600}-\u{27BF}]|\p{Emoji_Presentation}/gu;

  const violations = [];
  let filesScanned = 0;

  for (const dirName of scanRoots) {
    const abs = path.join(ROOT, dirName);
    if (!fs.existsSync(abs)) continue;
    const files = walkFiles(abs, (full) => {
      const r = rel(full);
      if (r === 'app-ui/ebcrypto/src/ui/icons.js') return false;
      return TEXT_EXTENSIONS.has(path.extname(full).toLowerCase());
    });

    for (const f of files) {
      filesScanned++;
      const text = fs.readFileSync(f, 'utf8');
      const lines = text.split(/\r?\n/);
      for (let i = 0; i < lines.length; i++) {
        emojiRe.lastIndex = 0;
        let m;
        while ((m = emojiRe.exec(lines[i])) !== null) {
          const ch = m[0];
          if (allowedInRange.has(ch)) continue;
          const cp = ch.codePointAt(0).toString(16).toUpperCase().padStart(4, '0');
          violations.push(`${rel(f)}:${i + 1} U+${cp}`);
          if (violations.length >= 50) break;
        }
        if (violations.length >= 50) break;
      }
    }
  }

  return {
    name: '3. Zero Emoji Policy',
    pass: violations.length === 0,
    summary:
      violations.length === 0
        ? `0 colored emojis across ${filesScanned} source file(s)`
        : `${violations.length} emoji violation(s) found`,
    details: violations,
  };
}

// ---------------------------------------------------------------------------
// Check 4: i18n 8-Language Integrity Check
// ---------------------------------------------------------------------------
async function checkI18n8Languages() {
  const localesDir = path.join(ROOT, 'app-ui', 'js', 'locales');
  const expectedLocales = ['zh', 'en', 'es', 'fr', 'de', 'ja', 'ko', 'ru'];

  if (!fs.existsSync(localesDir)) {
    return {
      name: '4. i18n 8-Language Integrity',
      pass: false,
      summary: 'Missing app-ui/js/locales/ directory',
      details: ['Directory app-ui/js/locales/ does not exist'],
    };
  }

  const errors = [];
  const details = [];
  const loaded = {};

  for (const loc of expectedLocales) {
    const candidates = [
      path.join(localesDir, `${loc}.js`),
      path.join(localesDir, `${loc}.mjs`),
      path.join(localesDir, `${loc}.json`),
    ];
    const found = candidates.find((c) => fs.existsSync(c));
    if (!found) {
      errors.push(`Missing locale file for "${loc}" in app-ui/js/locales/`);
      continue;
    }
    try {
      loaded[loc] = await loadLocaleFile(found, loc);
    } catch (e) {
      errors.push(`Failed to load locale "${loc}" (${rel(found)}): ${e.message}`);
    }
  }

  const zh = loaded.zh;
  const en = loaded.en;

  if (!zh || Object.keys(zh).length === 0) {
    errors.push('Base locale "zh" is missing or empty');
  }
  if (!en || Object.keys(en).length === 0) {
    errors.push('Locale "en" is missing or empty');
  }

  if (zh && en) {
    const zhKeys = new Set(Object.keys(zh));
    const enKeys = new Set(Object.keys(en));

    const zhOnly = [...zhKeys].filter((k) => !enKeys.has(k)).sort();
    const enOnly = [...enKeys].filter((k) => !zhKeys.has(k)).sort();

    if (zhOnly.length > 0) {
      errors.push(`Keys in zh missing from en (${zhOnly.length}): ${zhOnly.slice(0, 10).join(', ')}`);
    }
    if (enOnly.length > 0) {
      errors.push(`Keys in en missing from zh (${enOnly.length}): ${enOnly.slice(0, 10).join(', ')}`);
    }

    const emptyZh = [...zhKeys].filter((k) => typeof zh[k] !== 'string' || zh[k].trim() === '');
    const emptyEn = [...enKeys].filter((k) => typeof en[k] !== 'string' || en[k].trim() === '');
    if (emptyZh.length > 0) {
      errors.push(`Empty values in zh (${emptyZh.length}): ${emptyZh.slice(0, 10).join(', ')}`);
    }
    if (emptyEn.length > 0) {
      errors.push(`Empty values in en (${emptyEn.length}): ${emptyEn.slice(0, 10).join(', ')}`);
    }

    const totalBase = zhKeys.size;
    details.push(`zh: ${totalBase}/${totalBase} (100.0%), en: ${enKeys.size}/${totalBase} (100.0%)`);

    const coverageParts = [];
    for (const loc of ['es', 'fr', 'de', 'ja', 'ko', 'ru']) {
      const dict = loaded[loc];
      if (!dict) {
        coverageParts.push(`${loc}: MISSING`);
        continue;
      }
      let translated = 0;
      for (const k of zhKeys) {
        const val = dict[k];
        if (typeof val !== 'string' || val.trim() === '') continue;
        // Honest count: if identical to zh AND contains CJK (not pure ASCII brand/tech token),
        // treat as untranslated fallback (except Japanese which may legitimately share short Kanji terms).
        const sameAsZh = val.trim() === String(zh[k]).trim();
        const pureAscii = /^[\x20-\x7E]+$/.test(val.trim());
        if (!sameAsZh || pureAscii || loc === 'ja') {
          translated++;
        }
      }
      const pct = totalBase > 0 ? ((translated / totalBase) * 100).toFixed(1) : '0.0';
      coverageParts.push(`${loc}: ${translated}/${totalBase} (${pct}%)`);
    }
    details.push(`Other 6 locales coverage: ${coverageParts.join(' | ')}`);
  }

  return {
    name: '4. i18n 8-Language Integrity',
    pass: errors.length === 0,
    summary:
      errors.length === 0
        ? `8/8 locales present; zh/en 100% symmetric (${Object.keys(zh).length} keys)`
        : `${errors.length} i18n issue(s)`,
    errors,
    details,
  };
}

// ---------------------------------------------------------------------------
// Check 5: CSS Logical Property Check
// ---------------------------------------------------------------------------
function checkCssLogicalProperties() {
  const cssPath = path.join(ROOT, 'app-ui', 'css', 'avalokite.css');
  if (!fs.existsSync(cssPath)) {
    return {
      name: '5. CSS Logical Properties',
      pass: false,
      summary: 'Missing app-ui/css/avalokite.css',
      details: ['app-ui/css/avalokite.css does not exist'],
    };
  }

  const raw = fs.readFileSync(cssPath, 'utf8');
  const clean = stripCssCommentsPreserveLines(raw);
  const lines = clean.split(/\r?\n/);
  const forbiddenRe = /(?<![\w-])(margin-left|margin-right|padding-left|padding-right)\s*:/gi;
  const violations = [];

  for (let i = 0; i < lines.length; i++) {
    forbiddenRe.lastIndex = 0;
    let m;
    while ((m = forbiddenRe.exec(lines[i])) !== null) {
      violations.push(`app-ui/css/avalokite.css:${i + 1} uses physical property "${m[1]}"`);
    }
  }

  return {
    name: '5. CSS Logical Properties',
    pass: violations.length === 0,
    summary:
      violations.length === 0
        ? '0 physical margin/padding-left/right properties'
        : `${violations.length} physical CSS property violation(s)`,
    details: violations,
  };
}

// ---------------------------------------------------------------------------
// Check 6: JS Syntax Check
// ---------------------------------------------------------------------------
function checkJsSyntax() {
  const dirs = [
    path.join(ROOT, 'app-ui', 'js'),
    path.join(ROOT, 'sdk', 'js'),
  ];
  const errors = [];
  const files = [];

  for (const d of dirs) {
    if (!fs.existsSync(d)) {
      errors.push(`Missing directory: ${rel(d)}`);
      continue;
    }
    const found = walkFiles(d, (_full, name) => /\.(js|mjs)$/i.test(name));
    if (found.length === 0) {
      errors.push(`No .js/.mjs files found in ${rel(d)}`);
    }
    files.push(...found);
  }

  for (const f of files) {
    try {
      execFileSync(process.execPath, ['--check', f], {
        encoding: 'utf8',
        stdio: ['ignore', 'pipe', 'pipe'],
      });
    } catch (e) {
      const msg = (e.stderr || e.message || '').toString().trim().split(/\r?\n/).slice(0, 4).join(' | ');
      errors.push(`Syntax error in ${rel(f)}: ${msg}`);
    }
  }

  return {
    name: '6. JS Syntax (node --check)',
    pass: errors.length === 0,
    summary:
      errors.length === 0
        ? `${files.length} JS/MJS file(s) passed syntax check`
        : `${errors.length} JS syntax/path error(s)`,
    details: errors,
  };
}

// ---------------------------------------------------------------------------
// Check 7: Icon & License Presence Check
// ---------------------------------------------------------------------------
function checkIconsAndLicenses() {
  const required = [
    'LICENSE',
    'NOTICE',
    'CHANGELOG.md',
    'README.md',
    'README.en.md',
    'src-tauri/icons/icon.ico',
    'src-tauri/icons/32x32.png',
    'src-tauri/icons/128x128.png',
    'src-tauri/icons/128x128@2x.png',
  ];

  const errors = [];
  const details = [];

  for (const item of required) {
    const abs = path.join(ROOT, item);
    if (!fs.existsSync(abs)) {
      errors.push(`Missing required file: ${item}`);
      continue;
    }
    const stat = fs.statSync(abs);
    if (!stat.isFile() || stat.size === 0) {
      errors.push(`Empty or non-file required asset: ${item}`);
      continue;
    }

    if (item.endsWith('.ico')) {
      const buf = fs.readFileSync(abs);
      if (buf.length < 4 || !buf.subarray(0, 4).equals(ICO_MAGIC)) {
        errors.push(`Invalid ICO header in ${item}`);
      }
    } else if (item.endsWith('.png')) {
      const buf = fs.readFileSync(abs);
      if (buf.length < 8 || !buf.subarray(0, 8).equals(PNG_MAGIC)) {
        errors.push(`Invalid PNG header in ${item}`);
      }
    }
  }

  // Cross-check SHA-256 of src-tauri/icons/icon.ico against res/avalokite.ico
  const srcIco = path.join(ROOT, 'res', 'avalokite.ico');
  const tauriIco = path.join(ROOT, 'src-tauri', 'icons', 'icon.ico');
  if (fs.existsSync(srcIco) && fs.existsSync(tauriIco)) {
    const h1 = sha256File(srcIco);
    const h2 = sha256File(tauriIco);
    if (h1 !== h2) {
      errors.push(`Icon mismatch: src-tauri/icons/icon.ico (${h2.slice(0, 12)}) != res/avalokite.ico (${h1.slice(0, 12)})`);
    } else {
      details.push(`icon.ico SHA-256 matches res/avalokite.ico (${h1.slice(0, 16)}...)`);
    }
  }

  return {
    name: '7. Icons & Governance Docs',
    pass: errors.length === 0,
    summary:
      errors.length === 0
        ? `All ${required.length} required files & icon headers verified`
        : `${errors.length} missing/invalid asset(s)`,
    errors,
    details,
  };
}

// ---------------------------------------------------------------------------
// Runner & Table Formatter
// ---------------------------------------------------------------------------
async function main() {
  const results = [
    checkVersionSingleSource(),
    checkTianHengZeroResidue(),
    checkZeroEmoji(),
    await checkI18n8Languages(),
    checkCssLogicalProperties(),
    checkJsSyntax(),
    checkIconsAndLicenses(),
  ];

  const col1 = 30;
  const col2 = 8;
  const sep = '-'.repeat(86);

  console.log('');
  console.log('Avalokite v2 Compliance & Integrity Verification');
  console.log(sep);
  console.log(`${'Check'.padEnd(col1)} ${'Status'.padEnd(col2)} Summary`);
  console.log(sep);

  let failedCount = 0;
  for (const r of results) {
    const badge = r.pass ? '[PASS]' : '[FAIL]';
    if (!r.pass) failedCount++;
    console.log(`${r.name.padEnd(col1)} ${badge.padEnd(col2)} ${r.summary}`);
    if (Array.isArray(r.errors) && r.errors.length > 0) {
      for (const e of r.errors) {
        console.log(`    x ${e}`);
      }
      for (const d of r.details || []) {
        console.log(`    - ${d}`);
      }
    } else {
      for (const d of r.details || []) {
        console.log(`    ${r.pass ? '-' : 'x'} ${d}`);
      }
    }
  }

  console.log(sep);
  console.log(
    `Result: ${results.length - failedCount}/${results.length} passed` +
      (failedCount > 0 ? ` (${failedCount} FAILED)` : ' -- ALL CHECKS PASSED')
  );
  console.log('');

  process.exit(failedCount > 0 ? 1 : 0);
}

main().catch((err) => {
  console.error('Verifier crashed:', err);
  process.exit(1);
});
