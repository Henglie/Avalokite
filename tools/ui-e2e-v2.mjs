#!/usr/bin/env node
/**
 * Avalokite v0.0.2 Real-Browser 4-Dimensional UI & Geometry Verification (`tools/ui-e2e-v2.mjs`).
 *
 * Serves `app-ui/` on a local loopback HTTP server and drives real Edge/Chrome via Playwright
 * (`channel: 'msedge'` or `'chrome'`) to verify:
 * 1. Zero console errors, zero uncaught page errors, zero failed HTTP requests, zero TianHeng font requests
 * 2. Exact bounding-box & out-of-bounds checks across 3 desktop viewports:
 *    860x580 (minimum window), 900x620 (default window), and 1280x800
 *    - All 7 views: documentElement.scrollWidth <= innerWidth + 1 and #workspace.scrollWidth <= clientWidth + 2
 *    - Every visible topbar child, action control & frameless window control (#btnWinMin/#btnWinMax/#btnWinClose)
 *      strictly within viewport bounds with zero overlap and <= 1px vertical center delta
 *    - Desktop #sidenav compact horizontal sidebar width = 168px (+/-2px), horizontal icon+label rows
 *      (iconRect.right <= labelRect.left + 2, |iconCenterY - labelCenterY| <= 1.5px), left-edge alignment <= 1px,
 *      and horizontal symmetry inside #sidenav <= 2px
 *    - Unified M3 borders & custom-styled <select> (appearance: none)
 * 3. Overlay out-of-bounds checks at 860x580:
 *    - Verify #topbarSearch / #globalSearchInput / #globalSearchPanel removed and #topbarDragSpacer spacious
 *    - #langPopover, #btnNewAvatarTop modal, and Avatar Inspector drawer strictly inside [0, 860] x [0, 580]
 * 4. Interactive Wave-3 & Universal Takeover Smoke Checks at 860x580:
 *    - Avatars batch toolbar & window arrange, Inspector Preferences + CacheStorage put + Archive extension,
 *      Kernels Universal Takeover Center + Binary Probe (takeover.probe_binary) + Live Probe (takeover.live_probe) +
 *      Custom Recipe creation (recipe.upsert) + Deconstruct/Transplant 8-slice flow,
 *      Geek Super-Controls/Proxy/HAR/Metrics/Strings, and Settings MCP Config 1-click generator
 * 5. Narrow viewport (720x580) drawer toggle (#btnDrawer) + zero overflow
 * 6. Theme switching (light / dark) + 8-language switching (zh -> en -> ja fallback) + English 860x580 geometry
 */

import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, '..');
const UI_DIR = path.join(ROOT, 'app-ui');

const VIEWPORTS = [
  { name: 'min-860x580', width: 860, height: 580 },
  { name: 'default-900x620', width: 900, height: 620 },
  { name: 'wide-1280x800', width: 1280, height: 800 },
];

const VIEW_IDS = ['dashboard', 'avatars', 'kernels', 'geek', 'openAccess', 'schedule', 'settings'];

const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.json': 'application/json; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.ico': 'image/x-icon',
  '.woff2': 'font/woff2',
};

function startStaticServer(rootDir) {
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      const cleanUrl = (req.url || '/').split('?')[0];
      const relPath = cleanUrl === '/' ? '/index.html' : cleanUrl;
      const fullPath = path.resolve(rootDir, '.' + decodeURIComponent(relPath));
      if (!fullPath.startsWith(rootDir) || !fs.existsSync(fullPath) || fs.statSync(fullPath).isDirectory()) {
        res.writeHead(404);
        res.end('Not Found');
        return;
      }
      const ext = path.extname(fullPath).toLowerCase();
      res.writeHead(200, { 'Content-Type': MIME[ext] || 'application/octet-stream' });
      fs.createReadStream(fullPath).pipe(res);
    });
    server.listen(0, '127.0.0.1', () => {
      resolve({ server, port: server.address().port });
    });
  });
}

function loadPlaywright() {
  const require = createRequire(import.meta.url);
  const candidates = [
    path.join(process.env.APPDATA || '', 'npm', 'node_modules', 'playwright'),
    'playwright',
  ];
  for (const c of candidates) {
    try {
      return require(c);
    } catch (_) {}
  }
  throw new Error('Playwright not found in global npm or node_modules');
}

function assert(cond, msg) {
  if (!cond) throw new Error(`UI ASSERT FAILED: ${msg}`);
}

function fmtRect(r) {
  return `[${r.left.toFixed(1)}, ${r.top.toFixed(1)} -> ${r.right.toFixed(1)}, ${r.bottom.toFixed(1)}] (${r.width.toFixed(1)}x${r.height.toFixed(1)})`;
}

function assertRectInsideViewport(rect, vw, vh, label) {
  assert(rect && rect.width > 0 && rect.height > 0, `${label} not visible / zero rect`);
  assert(
    rect.left >= -0.5 && rect.top >= -0.5 && rect.right <= vw + 0.5 && rect.bottom <= vh + 0.5,
    `${label} out of viewport [0..${vw}] x [0..${vh}]: ${fmtRect(rect)}`
  );
}

async function measureShellGeometry(page) {
  return page.evaluate(() => {
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const docScrollW = document.documentElement.scrollWidth;
    const ws = document.getElementById('workspace');
    const wsScrollW = ws ? ws.scrollWidth : 0;
    const wsClientW = ws ? ws.clientWidth : 0;

    // Inspect every direct child of header.topbar and key interactive descendants
    const topbar = document.querySelector('header.topbar');
    const topbarRect = topbar ? topbar.getBoundingClientRect() : null;
    const topbarItems = [];
    if (topbar) {
      const candidates = [
        ...topbar.children,
        ...topbar.querySelectorAll(
          '#topbarDragSpacer, #bridgeModeBadge, #btnNewAvatarTop, #btnLang, #btnTheme, #winControls, #btnWinMin, #btnWinMax, #btnWinClose, .topbar-brand'
        ),
      ];
      const seen = new Set();
      for (const el of candidates) {
        if (seen.has(el)) continue;
        seen.add(el);
        const cs = getComputedStyle(el);
        if (cs.display === 'none' || cs.visibility === 'hidden') continue;
        const r = el.getBoundingClientRect();
        if (r.width === 0 && r.height === 0) continue;
        topbarItems.push({
          id: el.id || el.className,
          left: r.left,
          top: r.top,
          right: r.right,
          bottom: r.bottom,
          width: r.width,
          height: r.height,
        });
      }
    }

    // Inspect frameless window controls (#btnWinMin, #btnWinMax, #btnWinClose)
    const winControls = ['#btnWinMin', '#btnWinMax', '#btnWinClose'].map((sel) => {
      const el = document.querySelector(sel);
      if (!el) return { id: sel, visible: false };
      const cs = getComputedStyle(el);
      const r = el.getBoundingClientRect();
      return {
        id: sel,
        visible: cs.display !== 'none' && cs.visibility !== 'hidden' && r.width > 0 && r.height > 0,
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
        width: r.width,
        height: r.height,
        centerY: r.top + r.height / 2,
      };
    });

    // Inspect #sidenav & its horizontal compact navigation pill buttons
    const nav = document.getElementById('sidenav');
    const navRect = nav ? nav.getBoundingClientRect() : null;
    const navVisible = nav ? getComputedStyle(nav).visibility !== 'hidden' && getComputedStyle(nav).display !== 'none' : false;
    const navButtons = [];
    if (nav && navRect) {
      for (const btn of nav.querySelectorAll('button[data-nav-view]')) {
        const r = btn.getBoundingClientRect();
        const ico = btn.querySelector('.avk-nav-icon');
        const lbl = btn.querySelector('.nav-label');
        const ir = ico ? ico.getBoundingClientRect() : null;
        const lr = lbl ? lbl.getBoundingClientRect() : null;
        const iconCenterY = ir ? ir.top + ir.height / 2 : 0;
        const labelCenterY = lr ? lr.top + lr.height / 2 : 0;
        const leftGap = r.left - navRect.left;
        const rightGap = navRect.right - r.right;
        navButtons.push({
          view: btn.dataset.navView,
          width: r.width,
          height: r.height,
          left: r.left,
          right: r.right,
          bottom: r.bottom,
          iconRight: ir ? ir.right : 0,
          labelLeft: lr ? lr.left : 0,
          iconCenterY,
          labelCenterY,
          centerYDelta: Math.abs(iconCenterY - labelCenterY),
          symDelta: Math.abs(leftGap - rightGap),
          leftGap,
          rightGap,
        });
      }
    }

    // Check any visible <select> elements inside #workspace use custom appearance: none
    const selectAppearances = [...document.querySelectorAll('#workspace select:not([multiple])')]
      .filter((el) => {
        const cs = getComputedStyle(el);
        return cs.display !== 'none' && cs.visibility !== 'hidden';
      })
      .map((el) => ({
        id: el.id || el.name || 'select',
        appearance: getComputedStyle(el).appearance || getComputedStyle(el).webkitAppearance,
      }));

    return {
      vw,
      vh,
      chrome: document.documentElement.getAttribute('data-chrome') || '',
      maximized: document.documentElement.getAttribute('data-maximized') === 'true',
      docScrollW,
      wsScrollW,
      wsClientW,
      topbarRect: topbarRect ? { left: topbarRect.left, top: topbarRect.top, right: topbarRect.right, bottom: topbarRect.bottom, width: topbarRect.width, height: topbarRect.height } : null,
      topbarItems,
      winControls,
      navVisible,
      navRect: navRect ? { left: navRect.left, top: navRect.top, right: navRect.right, bottom: navRect.bottom, width: navRect.width, height: navRect.height } : null,
      navScrollH: nav ? nav.scrollHeight : 0,
      navClientH: nav ? nav.clientHeight : 0,
      navButtons,
      selectAppearances,
      dragSpacerWidth: (() => {
        const el = document.getElementById('topbarDragSpacer');
        return el ? el.getBoundingClientRect().width : 0;
      })(),
      topbarLeafSeq: [...document.querySelectorAll('.topbar-brand, #bridgeModeBadge, #btnNewAvatarTop, #btnLang, #btnTheme, #btnWinMin, #btnWinMax, #btnWinClose')]
        .filter((el) => getComputedStyle(el).display !== 'none' && getComputedStyle(el).visibility !== 'hidden')
        .map((el) => {
          const r = el.getBoundingClientRect();
          return { id: el.id || el.className, left: r.left, right: r.right, top: r.top, bottom: r.bottom };
        }),
      workspaceTextLen: (ws?.innerText || '').trim().length,
    };
  });
}

function assertDesktopGeometry(g, label) {
  assert(
    g.docScrollW <= g.vw + 1,
    `${label}: documentElement.scrollWidth (${g.docScrollW}) > innerWidth (${g.vw}) + 1`
  );
  assert(
    g.wsScrollW <= g.wsClientW + 2,
    `${label}: #workspace.scrollWidth (${g.wsScrollW}) > #workspace.clientWidth (${g.wsClientW}) + 2`
  );
  assert(g.workspaceTextLen > 40, `${label}: #workspace rendered too little text (${g.workspaceTextLen})`);
  assert(g.chrome === 'frameless', `${label}: expected data-chrome="frameless", got "${g.chrome}"`);

  assert(g.topbarItems.length >= 8, `${label}: expected >= 8 visible topbar items (incl. frameless controls), got ${g.topbarItems.length}`);
  assert(g.dragSpacerWidth >= 20, `${label}: expected spacious #topbarDragSpacer >= 20px, got ${g.dragSpacerWidth.toFixed(1)}px`);
  for (const item of g.topbarItems) {
    assert(
      item.left >= -1 && item.right <= g.vw + 1 && item.bottom <= 64,
      `${label}: topbar child '${item.id}' out of bounds: ${fmtRect(item)} (vw=${g.vw})`
    );
  }
  assert(g.topbarLeafSeq.length === 8, `${label}: expected all 8 desktop topbar controls visible (search removed), got ${g.topbarLeafSeq.length}`);
  for (let i = 1; i < g.topbarLeafSeq.length; i++) {
    const prev = g.topbarLeafSeq[i - 1];
    const curr = g.topbarLeafSeq[i];
    assert(
      prev.right <= curr.left + 0.5,
      `${label}: topbar overlap between '${prev.id}' (right=${prev.right.toFixed(1)}) and '${curr.id}' (left=${curr.left.toFixed(1)})`
    );
  }

  // Verify frameless window controls visibility, bounds & horizontal alignment (centerY delta <= 1px)
  assert(g.winControls.length === 3, `${label}: expected 3 window controls`);
  for (const wc of g.winControls) {
    assert(wc.visible, `${label}: window control ${wc.id} not visible`);
    assert(
      wc.left >= -1 && wc.right <= g.vw + 1 && wc.top >= -1 && wc.bottom <= 60,
      `${label}: window control ${wc.id} out of bounds: ${fmtRect(wc)}`
    );
  }
  const wcCenterYs = g.winControls.map((w) => w.centerY);
  const wcYDelta = Math.max(...wcCenterYs) - Math.min(...wcCenterYs);
  assert(
    wcYDelta <= 1.0,
    `${label}: window controls centerY misaligned (delta=${wcYDelta.toFixed(2)}px > 1px)`
  );

  // Verify #sidenav horizontal compact desktop sidebar (168px +/-2px)
  assert(g.navVisible && g.navRect, `${label}: #sidenav must be visible on desktop (${g.vw}x${g.vh})`);
  assert(
    Math.abs(g.navRect.width - 168) <= 2,
    `${label}: #sidenav width (${g.navRect.width.toFixed(1)}px) != 168px (+/-2px)`
  );
  assert(
    g.navScrollH <= g.navClientH + 1,
    `${label}: #sidenav vertical overflow (${g.navScrollH}px > ${g.navClientH}px)`
  );
  assert(g.navButtons.length === 7, `${label}: expected 7 nav buttons, got ${g.navButtons.length}`);

  const leftEdges = g.navButtons.map((b) => b.left);
  const leftEdgeSpread = Math.max(...leftEdges) - Math.min(...leftEdges);
  assert(
    leftEdgeSpread <= 1.0,
    `${label}: nav button left edges misaligned (spread=${leftEdgeSpread.toFixed(2)}px > 1px)`
  );

  for (const b of g.navButtons) {
    assert(
      b.iconRight <= b.labelLeft + 2,
      `${label}: nav button '${b.view}' is not horizontal (iconRight=${b.iconRight.toFixed(1)} > labelLeft=${b.labelLeft.toFixed(1)} + 2)`
    );
    assert(
      b.centerYDelta <= 1.5,
      `${label}: nav button '${b.view}' icon/label vertical center misaligned (|iconCY - labelCY|=${b.centerYDelta.toFixed(2)}px > 1.5px)`
    );
    assert(
      b.symDelta <= 2.0,
      `${label}: nav button '${b.view}' not horizontally symmetric inside #sidenav (leftGap=${b.leftGap.toFixed(1)}, rightGap=${b.rightGap.toFixed(1)}, delta=${b.symDelta.toFixed(2)}px > 2px)`
    );
  }

  // Verify unified custom <select> styling (zero native OS select borders)
  for (const sel of g.selectAppearances) {
    assert(
      sel.appearance === 'none',
      `${label}: <select id="${sel.id}"> must use custom M3 appearance: none, got "${sel.appearance}"`
    );
  }
}

async function main() {
  if (!fs.existsSync(path.join(UI_DIR, 'index.html'))) {
    throw new Error(`Missing ${path.join(UI_DIR, 'index.html')}`);
  }
  const { chromium } = loadPlaywright();
  const { server, port } = await startStaticServer(UI_DIR);
  const url = `http://127.0.0.1:${port}/index.html?chrome=1`;

  const consoleErrors = [];
  const pageErrors = [];
  const failedReqs = [];
  const requestedUrls = [];

  let browser;
  try {
    try {
      browser = await chromium.launch({ channel: 'msedge', headless: true });
    } catch (_) {
      browser = await chromium.launch({ channel: 'chrome', headless: true });
    }
    const context = await browser.newContext({ viewport: { width: 900, height: 620 } });
    const page = await context.newPage();

    page.on('console', (msg) => {
      if (msg.type() === 'error') {
        const loc = msg.location()?.url || '';
        const txt = msg.text();
        if (loc.includes('127.0.0.1:17890') || (txt.includes('ERR_CONNECTION_REFUSED') && requestedUrls.some((u) => u.includes('127.0.0.1:17890')))) {
          return;
        }
        consoleErrors.push(`${txt} (${loc})`);
      }
    });
    page.on('pageerror', (err) => pageErrors.push(String(err)));
    page.on('request', (req) => requestedUrls.push(req.url()));
    page.on('response', (res) => {
      const u = res.url();
      if (u.includes('127.0.0.1:17890')) return;
      if (res.status() >= 400) failedReqs.push(`${res.status()} ${u}`);
    });

    await page.goto(url, { waitUntil: 'networkidle' });
    await page.waitForTimeout(450);

    // 1. Basic health & zero TianHeng font requests
    assert(pageErrors.length === 0, `Uncaught page errors: ${pageErrors.join(' | ')}`);
    assert(failedReqs.length === 0, `Failed local asset requests: ${failedReqs.join(' | ')}`);
    const thReqs = requestedUrls.filter((u) => /fonts\/th|cheonhyeong|th-ctf/i.test(u));
    assert(thReqs.length === 0, `TianHeng font requests detected: ${thReqs.join(', ')}`);

    // 2. Verify M3 tokens loaded
    const styleCheck = await page.evaluate(() => {
      const root = document.documentElement;
      const cs = getComputedStyle(root);
      return {
        lang: root.lang,
        title: document.title,
        primary: cs.getPropertyValue('--primary').trim(),
        navCount: document.querySelectorAll('#sidenav button[data-nav-view]').length,
        bodyLen: (document.body.innerText || '').trim().length,
      };
    });
    assert(styleCheck.bodyLen > 100, `Page rendered too little text (${styleCheck.bodyLen})`);
    assert(styleCheck.primary.length > 0, 'M3 --primary CSS token missing');
    assert(styleCheck.navCount === 7, `Expected 7 nav buttons, found ${styleCheck.navCount}`);
    console.log(`[PASS] Initial M3 load: lang=${styleCheck.lang}, primary=${styleCheck.primary}, navs=${styleCheck.navCount}, textLen=${styleCheck.bodyLen}`);

    // 3. Exhaustive 3-Viewport x 7-View Bounding-Box & Overflow Verification
    for (const vp of VIEWPORTS) {
      await page.setViewportSize({ width: vp.width, height: vp.height });
      await page.waitForTimeout(160);

      let maxCenterYDelta = 0;
      let maxSymDelta = 0;
      let maxWsOverflow = 0;
      let maxTopbarRight = 0;
      let maxTopbarBottom = 0;
      let navWidth = 0;

      for (const viewId of VIEW_IDS) {
        const navBtn = page.locator(`#sidenav button[data-nav-view="${viewId}"]`);
        await navBtn.click();
        await page.waitForTimeout(150);

        const g = await measureShellGeometry(page);
        assertDesktopGeometry(g, `${vp.name}/${viewId}`);

        navWidth = g.navRect.width;
        for (const b of g.navButtons) {
          maxCenterYDelta = Math.max(maxCenterYDelta, b.centerYDelta);
          maxSymDelta = Math.max(maxSymDelta, b.symDelta);
        }
        maxWsOverflow = Math.max(maxWsOverflow, g.wsScrollW - g.wsClientW);
        for (const it of g.topbarItems) {
          maxTopbarRight = Math.max(maxTopbarRight, it.right);
          maxTopbarBottom = Math.max(maxTopbarBottom, it.bottom);
        }
      }

      console.log(
        `[PASS] Viewport ${vp.width}x${vp.height} (7/7 views): sidenav=${navWidth.toFixed(1)}px, maxIconLabelCY=${maxCenterYDelta.toFixed(2)}px, maxSymDelta=${maxSymDelta.toFixed(2)}px, topbarMaxRight=${maxTopbarRight.toFixed(1)}px, topbarMaxBottom=${maxTopbarBottom.toFixed(1)}px, maxWsDelta=${maxWsOverflow}px`
      );
    }

    // 3b. Verify frameless outer frame toggles cleanly on maximize/restore
    const frameCheck = await page.evaluate(() => ({
      borderBefore: getComputedStyle(document.body).borderTopWidth,
      maximizedBefore: document.documentElement.getAttribute('data-maximized'),
    }));
    assert(frameCheck.borderBefore === '1px', `Expected 1px unified frameless outer border, got ${frameCheck.borderBefore}`);
    await page.locator('#btnWinMax').click();
    await page.waitForTimeout(80);
    const frameMax = await page.evaluate(() => ({
      borderMax: getComputedStyle(document.body).borderTopWidth,
      maximized: document.documentElement.getAttribute('data-maximized'),
    }));
    assert(frameMax.maximized === 'true' && frameMax.borderMax === '0px', `Expected maximized border 0px, got ${JSON.stringify(frameMax)}`);
    await page.locator('#btnWinMax').click();
    await page.waitForTimeout(80);
    const frameRestored = await page.evaluate(() => ({
      borderAfter: getComputedStyle(document.body).borderTopWidth,
      maximizedAfter: document.documentElement.getAttribute('data-maximized'),
    }));
    assert(frameRestored.borderAfter === '1px' && !frameRestored.maximizedAfter, `Expected restored 1px border, got ${JSON.stringify(frameRestored)}`);
    console.log('[PASS] Frameless outer border & maximize/restore state toggle verified (1px -> 0px -> 1px)');

    // 4. Overlay Out-of-Bounds Checks at Minimum Window 860x580
    await page.setViewportSize({ width: 860, height: 580 });
    await page.waitForTimeout(160);

    // 4a. #langPopover
    await page.locator('#btnLang').click();
    await page.waitForTimeout(150);
    const langRect = await page.evaluate(() => {
      const el = document.getElementById('langPopover');
      if (!el || el.hidden) return null;
      const r = el.getBoundingClientRect();
      return { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height };
    });
    assertRectInsideViewport(langRect, 860, 580, '#langPopover @ 860x580');
    await page.keyboard.press('Escape');
    await page.waitForTimeout(100);
    console.log(`[PASS] #langPopover @ 860x580 inside bounds: ${fmtRect(langRect)}`);

    // 4b. Verify topbar search box is cleanly removed (D-20261204-11)
    const searchRemovedCheck = await page.evaluate(() => ({
      topbarSearch: document.getElementById('topbarSearch'),
      globalSearchInput: document.getElementById('globalSearchInput'),
      globalSearchPanel: document.getElementById('globalSearchPanel'),
      dragSpacerW: document.getElementById('topbarDragSpacer')?.getBoundingClientRect().width || 0,
    }));
    assert(searchRemovedCheck.topbarSearch === null, '#topbarSearch must be removed (null)');
    assert(searchRemovedCheck.globalSearchInput === null, '#globalSearchInput must be removed (null)');
    assert(searchRemovedCheck.globalSearchPanel === null, '#globalSearchPanel must be removed (null)');
    assert(searchRemovedCheck.dragSpacerW >= 20, `#topbarDragSpacer should provide spacious drag area (>=20px), got ${searchRemovedCheck.dragSpacerW}`);
    console.log(`[PASS] Topbar search cleanly removed (null) & #topbarDragSpacer=${searchRemovedCheck.dragSpacerW.toFixed(1)}px @ 860x580`);

    // 4c. #btnNewAvatarTop modal
    await page.locator('#btnNewAvatarTop').click();
    await page.waitForTimeout(240);
    const modalMetrics = await page.evaluate(() => {
      const dlg = document.querySelector('.avk-modal, [role="dialog"]');
      if (!dlg) return null;
      const r = dlg.getBoundingClientRect();
      const body = dlg.querySelector('.avk-dialog-body');
      const head = dlg.querySelector('.avk-dialog-head');
      const foot = dlg.querySelector('.avk-dialog-foot');
      const hr = head ? head.getBoundingClientRect() : null;
      const fr = foot ? foot.getBoundingClientRect() : null;
      return {
        rect: { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height },
        headRect: hr ? { left: hr.left, top: hr.top, right: hr.right, bottom: hr.bottom, width: hr.width, height: hr.height } : null,
        footRect: fr ? { left: fr.left, top: fr.top, right: fr.right, bottom: fr.bottom, width: fr.width, height: fr.height } : null,
        bodyScrollW: body ? body.scrollWidth : 0,
        bodyClientW: body ? body.clientWidth : 0,
      };
    });
    assert(modalMetrics !== null, 'Clicking #btnNewAvatarTop did not open modal dialog');
    assertRectInsideViewport(modalMetrics.rect, 860, 580, 'New Avatar Modal @ 860x580');
    assertRectInsideViewport(modalMetrics.headRect, 860, 580, 'New Avatar Modal header @ 860x580');
    assertRectInsideViewport(modalMetrics.footRect, 860, 580, 'New Avatar Modal footer @ 860x580');
    assert(
      modalMetrics.bodyScrollW <= modalMetrics.bodyClientW + 2,
      `New Avatar Modal body horizontal overflow: ${modalMetrics.bodyScrollW} > ${modalMetrics.bodyClientW}`
    );
    await page.keyboard.press('Escape');
    await page.waitForTimeout(220);
    const modalAfterEsc = await page.evaluate(() => document.querySelectorAll('.avk-modal, .avk-drawer, [role="dialog"]').length);
    assert(modalAfterEsc === 0, `Escape did not close modal (remaining=${modalAfterEsc})`);
    console.log(`[PASS] New Avatar Modal @ 860x580 inside bounds: ${fmtRect(modalMetrics.rect)}, bodyOverflow=${modalMetrics.bodyScrollW - modalMetrics.bodyClientW}px`);

    // 4d. Avatar Inspector drawer (on Avatars view)
    await page.locator('#sidenav button[data-nav-view="avatars"]').click();
    await page.waitForTimeout(180);
    const inspectBtn = page.locator('[data-act-inspect]').first();
    assert((await inspectBtn.count()) > 0, 'No [data-act-inspect] button found on Avatars view');
    await inspectBtn.click();
    await page.waitForTimeout(260);
    const drawerMetrics = await page.evaluate(() => {
      const dr = document.querySelector('.avk-drawer, .avk-dialog-drawer');
      if (!dr) return null;
      const r = dr.getBoundingClientRect();
      const body = dr.querySelector('.avk-dialog-body');
      return {
        rect: { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height },
        bodyScrollW: body ? body.scrollWidth : 0,
        bodyClientW: body ? body.clientWidth : 0,
      };
    });
    assert(drawerMetrics !== null, 'Clicking [data-act-inspect] did not open Avatar Inspector drawer');
    assertRectInsideViewport(drawerMetrics.rect, 860, 580, 'Avatar Inspector Drawer @ 860x580');
    assert(
      drawerMetrics.bodyScrollW <= drawerMetrics.bodyClientW + 2,
      `Avatar Inspector Drawer body horizontal overflow: ${drawerMetrics.bodyScrollW} > ${drawerMetrics.bodyClientW}`
    );
    await page.keyboard.press('Escape');
    await page.waitForTimeout(220);
    const drawerAfterEsc = await page.evaluate(() => document.querySelectorAll('.avk-drawer, [role="dialog"]').length);
    assert(drawerAfterEsc === 0, `Escape did not close drawer (remaining=${drawerAfterEsc})`);
    console.log(`[PASS] Avatar Inspector Drawer @ 860x580 inside bounds: ${fmtRect(drawerMetrics.rect)}, bodyOverflow=${drawerMetrics.bodyScrollW - drawerMetrics.bodyClientW}px`);

    // 4e. Wave-3 Interactive Capability Smoke Checks @ 860x580
    // 4e-1: Avatars batch toolbar & window arrange
    await page.locator('[data-select-avatar]').nth(0).check();
    await page.locator('[data-select-avatar]').nth(1).check();
    await page.waitForTimeout(140);
    const batchVis = await page.evaluate(() => ({
      launch: Boolean(document.getElementById('senjuLaunch')),
      stop: Boolean(document.getElementById('senjuStop')),
      clone: Boolean(document.getElementById('senjuBatchClone')),
      tplSel: Boolean(document.getElementById('senjuTplSelect')),
      tplBtn: Boolean(document.getElementById('senjuApplyTpl')),
    }));
    assert(batchVis.launch && batchVis.stop && batchVis.clone && batchVis.tplSel && batchVis.tplBtn, `Batch toolbar controls missing: ${JSON.stringify(batchVis)}`);
    await page.locator('#avArrangeTileBtn').click();
    await page.waitForTimeout(100);
    assertDesktopGeometry(await measureShellGeometry(page), 'min-860x580/wave3-batch');
    await page.locator('#senjuClear').click();
    await page.waitForTimeout(100);

    // 4e-2: Inspector Tabs Activate + Preferences tab + CacheStorage Put + Archive Extension Install + Wave 4 Avatar Editor Tabs
    await page.locator('[data-act-inspect="avk-agent-01"]').click();
    await page.waitForTimeout(220);
    const activateTabCount = await page.locator('[data-activate-tab]').count();
    assert(activateTabCount > 0, 'Inspector Tabs tab missing [data-activate-tab] button');
    await page.locator('[data-activate-tab]').first().click();
    await page.waitForTimeout(140);
    await page.locator('[data-ins-tab="prefs"]').click();
    await page.waitForTimeout(160);
    assert((await page.locator('#prefsSaveBtn').count()) === 1, 'Inspector Preferences tab missing #prefsSaveBtn');
    await page.locator('#prefsSaveBtn').click();
    await page.waitForTimeout(160);
    await page.locator('[data-ins-tab="storage"]').click();
    await page.waitForTimeout(160);
    assert((await page.locator('#csPutBtn').count()) === 1, 'Inspector Storage tab missing #csPutBtn');
    await page.locator('#csPutBtn').click();
    await page.waitForTimeout(160);
    const cacheText = await page.locator('#csListHost').innerText();
    assert(cacheText.includes('avk-override.json'), `CacheStorage put entry did not appear in #csListHost: ${cacheText.slice(0, 120)}`);
    const drawerOverflowStorage = await page.evaluate(() => {
      const b = document.querySelector('.avk-drawer .avk-dialog-body');
      return b ? b.scrollWidth - b.clientWidth : 0;
    });
    assert(drawerOverflowStorage <= 2, `Inspector Storage tab horizontal overflow: ${drawerOverflowStorage}px`);
    await page.locator('[data-ins-tab="extensions"]').click();
    await page.waitForTimeout(160);
    await page.locator('#extArchiveInput').fill('C:\\Temp\\demo-ext.crx');
    await page.locator('#extInstallArchiveBtn').click();
    await page.waitForTimeout(160);
    await page.keyboard.press('Escape');
    await page.waitForTimeout(220);

    // Wave 4 Avatar Editor Tabs check (Network resource filter + SSRF, Identity time-freeze, Extensions inpage devtools, Access CDP gateway + idle timeout)
    await page.locator('[data-act-edit="avk-agent-01"]').click();
    await page.waitForTimeout(220);
    await page.locator('[data-ed-tab="network"]').click();
    await page.waitForTimeout(120);
    assert((await page.locator('#avEditorForm input[name="blocked_resource_types"][value="image"]').count()) === 1, 'Avatar Editor Network tab missing resource block checkbox');
    assert((await page.locator('#avEditorForm input[name="block_private_networks"]').count()) === 1, 'Avatar Editor Network tab missing block_private_networks');
    assert((await page.locator('#avEditorForm input[name="blocked_cidrs"]').count()) === 1, 'Avatar Editor Network tab missing blocked_cidrs');
    assert((await page.locator('#avEditorForm input[name="easylist_enabled"]').count()) === 1, 'Avatar Editor Network tab missing easylist_enabled');
    assert((await page.locator('#avEditorForm textarea[name="easylist_rules"]').count()) === 1, 'Avatar Editor Network tab missing easylist_rules');
    assert((await page.locator('#avEditorForm input[name="host_rate_limit_ms"]').count()) === 1, 'Avatar Editor Network tab missing host_rate_limit_ms');
    assert((await page.locator('#avEditorForm input[name="host_rate_limit_burst"]').count()) === 1, 'Avatar Editor Network tab missing host_rate_limit_burst');
    await page.locator('#avEditorForm input[name="easylist_enabled"]').check();
    await page.locator('#avEditorForm textarea[name="easylist_rules"]').fill('||ads.example^');
    await page.locator('#avEditorForm input[name="host_rate_limit_ms"]').fill('120');
    await page.locator('#avEditorForm input[name="host_rate_limit_burst"]').fill('3');
    const netTabOverflow = await page.evaluate(() => {
      const b = document.querySelector('.avk-modal .avk-dialog-body');
      return b ? b.scrollWidth - b.clientWidth : 0;
    });
    assert(netTabOverflow <= 2, `Avatar Editor Wave 5 Network tab horizontal overflow: ${netTabOverflow}px`);
    await page.locator('[data-ed-tab="identity"]').click();
    await page.waitForTimeout(120);
    assert((await page.locator('#avEditorForm input[name="deterministic_freeze"]').count()) === 1, 'Avatar Editor Identity tab missing deterministic_freeze');
    assert((await page.locator('#avEditorForm input[name="freeze_epoch_ms"]').count()) === 1, 'Avatar Editor Identity tab missing freeze_epoch_ms');
    await page.locator('[data-ed-tab="extensions"]').click();
    await page.waitForTimeout(120);
    assert((await page.locator('#avEditorForm input[name="inpage_devtools"]').count()) === 1, 'Avatar Editor Extensions tab missing inpage_devtools');
    await page.locator('[data-ed-tab="access"]').click();
    await page.waitForTimeout(120);
    assert((await page.locator('#avEditorForm input[name="cdp_gateway_enabled"]').count()) === 1, 'Avatar Editor Access tab missing cdp_gateway_enabled');
    assert((await page.locator('#avEditorForm input[name="idle_timeout_secs"]').count()) === 1, 'Avatar Editor Access tab missing idle_timeout_secs');
    const editorBodyOverflow = await page.evaluate(() => {
      const b = document.querySelector('.avk-modal .avk-dialog-body');
      return b ? b.scrollWidth - b.clientWidth : 0;
    });
    assert(editorBodyOverflow <= 2, `Avatar Editor Wave 4 tabs horizontal overflow: ${editorBodyOverflow}px`);
    await page.keyboard.press('Escape');
    await page.waitForTimeout(220);

    // 4e-3: Kernels Universal Takeover Center + Binary Probe + Live Probe + Custom Recipe + Deconstruct/Transplant
    await page.locator('#sidenav button[data-nav-view="kernels"]').click();
    await page.waitForTimeout(180);
    assert((await page.locator('#universalTakeoverCenter').count()) === 1, 'Kernels view missing #universalTakeoverCenter');
    assert((await page.locator('#utBrowserSelect option').count()) >= 10, 'Expected >= 10 browser options in #utBrowserSelect');
    assert((await page.locator('#utUaPreset option').count()) === 5, 'Expected 5 Mobile/Desktop UA presets in #utUaPreset');

    // Static binary probe (takeover.probe_binary)
    await page.locator('#utProbePath').fill('D:\\Portable\\360se\\360se.exe');
    await page.locator('#utStaticProbeBtn').click();
    await page.waitForTimeout(140);
    const probeText = await page.locator('#utProbeResultHost').innerText();
    assert(
      probeText.includes('dualcore_chromium') && probeText.includes('chrome.dll'),
      `Static binary probe did not render expected engine/markers: ${probeText.slice(0, 180)}`
    );
    assert((await page.locator('#utUseProbeTakeoverBtn').count()) === 1, 'Missing #utUseProbeTakeoverBtn after static probe');

    // Isolated live probe (takeover.live_probe)
    await page.locator('#utLiveProbeBtn').click();
    await page.waitForTimeout(140);
    const liveProbeText = await page.locator('#utLiveProbeResultHost').innerText();
    assert(
      liveProbeText.includes('CDP') && liveProbeText.includes('ms'),
      `Isolated live probe did not render expected status: ${liveProbeText.slice(0, 180)}`
    );

    // Custom Adapter Recipe creation modal & upsert (recipe.upsert)
    await page.locator('#rcNewRecipeBtn').click();
    await page.waitForTimeout(220);
    const rcModalMetrics = await page.evaluate(() => {
      const dlg = document.querySelector('.avk-modal, [role="dialog"]');
      if (!dlg) return null;
      const r = dlg.getBoundingClientRect();
      const body = dlg.querySelector('.avk-dialog-body');
      return {
        rect: { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height },
        bodyScrollW: body ? body.scrollWidth : 0,
        bodyClientW: body ? body.clientWidth : 0,
      };
    });
    assert(rcModalMetrics !== null, 'Clicking #rcNewRecipeBtn did not open Custom Recipe modal');
    assertRectInsideViewport(rcModalMetrics.rect, 860, 580, 'Custom Recipe Modal @ 860x580');
    assert(
      rcModalMetrics.bodyScrollW <= rcModalMetrics.bodyClientW + 2,
      `Custom Recipe Modal body horizontal overflow: ${rcModalMetrics.bodyScrollW} > ${rcModalMetrics.bodyClientW}`
    );
    await page.locator('#rcId').fill('custom-demo-browser');
    await page.locator('#rcName').fill('自定义演示浏览器');
    await page.locator('#rcExeNames').fill('demo.exe');
    await page.locator('#rcIsolateEnv').check();
    await page.locator('[data-rc-save]').click();
    await page.waitForTimeout(240);
    await page.locator('[data-recipe-cat="custom"]').click();
    await page.waitForTimeout(120);
    assert(
      (await page.locator('[data-recipe-card="custom-demo-browser"]').count()) === 1,
      'Custom recipe card custom-demo-browser did not appear after recipe.upsert'
    );
    assert(
      (await page.locator('[data-del-recipe="custom-demo-browser"]').count()) === 1,
      'Custom recipe card missing delete button [data-del-recipe="custom-demo-browser"]'
    );
    await page.locator('[data-recipe-cat="all"]').click();
    await page.waitForTimeout(100);

    // Deconstruct & Transplant 8-slice check
    await page.locator('#decAnalyzeBtn').click();
    await page.waitForTimeout(160);
    const sliceCount = await page.locator('[data-slice-kind]').count();
    assert(sliceCount === 8, `Expected 8 physical slices after home.deconstruct, got ${sliceCount}`);
    await page.locator('#decTransplantBtn').click();
    await page.waitForTimeout(160);
    const reportLen = (await page.locator('#decReportOut').innerText()).trim().length;
    assert(reportLen > 10, 'Transplant report did not render in #decReportOut');
    const geckoBidiText = (await page.locator('[data-matrix-row="gecko"] [data-cap-bidi="gecko"]').innerText()).trim();
    assert(geckoBidiText.includes('✓'), `Expected Gecko WebDriver BiDi capability check in matrix, got "${geckoBidiText}"`);
    assertDesktopGeometry(await measureShellGeometry(page), 'min-860x580/universal-takeover');

    // 4e-4: Geek Agent Super-Controls + Wave 4 Markdown/Structured/WebMCP/Recorder + Page Mirror/Diff/InPage/Pump/Dialog + Proxy Resource/SSRF + Process Metrics/Strings
    await page.locator('#sidenav button[data-nav-view="geek"]').click();
    await page.waitForTimeout(180);
    assert((await page.locator('#gkSuperControls').count()) === 1, 'Geek Agent tab missing #gkSuperControls');
    await page.locator('#gkActSmooth').check();
    await page.locator('#gkActActionSelect').selectOption('double_click');
    await page.locator('#gkActTargetInput').fill('e1');
    await page.locator('#gkActRunBtn').click();
    await page.waitForTimeout(120);
    await page.locator('#gkWaitText').fill('Example');
    await page.locator('#gkWaitUntil').selectOption('settled');
    await page.locator('#gkWaitRunBtn').click();
    await page.waitForTimeout(120);
    await page.locator('#gkScrollRunBtn').click();
    await page.waitForTimeout(100);
    await page.locator('#gkScrollWheelBtn').click();
    await page.waitForTimeout(120);
    await page.locator('#gkPageStateBtn').click();
    await page.waitForTimeout(120);
    const pageStateText = await page.locator('#gkPageStateBadge').innerText();
    assert(
      pageStateText.includes('200') && pageStateText.includes('complete'),
      `PageState probe did not render HTTP status & readyState: ${pageStateText}`
    );
    await page.locator('#gkMdContentNeg').check();
    await page.locator('#gkMdDumpBtn').click();
    await page.waitForTimeout(120);
    const mdOutText = await page.locator('#gkExtractOut').innerText();
    const mdMetaText = await page.locator('#gkExtractMeta').innerText();
    assert(mdOutText.includes('#'), `Markdown dump did not populate #gkExtractOut: ${mdOutText.slice(0, 120)}`);
    assert(mdMetaText.includes('content_negotiation'), `Markdown dump with prefer_content_negotiation did not show source chip: ${mdMetaText}`);
    await page.locator('#gkAxTreeBtn').click();
    await page.waitForTimeout(120);
    const axTreeText = await page.locator('#gkAxTreeOut').innerText();
    const axMetaText = await page.locator('#gkAxMeta').innerText();
    assert(axTreeText.includes('[i ax1]'), `AXTree semantic tree did not render [i ax1]: ${axTreeText.slice(0, 140)}`);
    assert(axMetaText.includes('11') && axMetaText.includes('6'), `AXTree meta did not show node/dropped counts: ${axMetaText}`);
    await page.locator('#gkStructDataBtn').click();
    await page.waitForTimeout(120);
    const structOutText = await page.locator('#gkExtractOut').innerText();
    assert(structOutText.includes('open_graph'), `Structured data did not populate #gkExtractOut: ${structOutText.slice(0, 120)}`);
    await page.locator('#gkWebmcpListBtn').click();
    await page.waitForTimeout(120);
    assert((await page.locator('[data-webmcp-call]').count()) >= 1, 'WebMCP probe did not render callable tools');
    await page.locator('#gkRecName').fill('E2E Smoke Script');
    await page.locator('#gkRecStartBtn').click();
    await page.waitForTimeout(100);
    await page.locator('#gkRecStopBtn').click();
    await page.waitForTimeout(140);
    assert((await page.locator('[data-scr-dry]').count()) >= 1, 'Recorder did not render saved scripts with dry-run');
    await page.locator('[data-scr-dry]').first().click();
    await page.waitForTimeout(120);
    await page.locator('[data-scr-exp-js]').first().click();
    await page.waitForTimeout(120);
    assertDesktopGeometry(await measureShellGeometry(page), 'min-860x580/wave4-geek-agent');

    await page.locator('[data-gk-tab="page"]').click();
    await page.waitForTimeout(160);
    // Wave 5: Pure-Rust Fast Fetch Lab + CookieJar sessions
    assert((await page.locator('#gkFastFetchPanel').count()) === 1, 'Geek Page tab missing #gkFastFetchPanel');
    await page.locator('#gkFastUrl').fill('https://example.org/docs');
    await page.locator('#gkFastSessionId').fill('demo-jar');
    await page.locator('#gkFastRunBtn').click();
    await page.waitForTimeout(140);
    const fastMetaText = await page.locator('#gkFastMeta').innerText();
    const fastLinksText = await page.locator('#gkFastLinks').innerText();
    const fastOutText = await page.locator('#gkFastOut').innerText();
    assert(
      fastMetaText.includes('200') && fastMetaText.includes('ms') && fastMetaText.includes('content_negotiation'),
      `Fast Fetch meta missing status/ms/source: ${fastMetaText}`
    );
    assert(fastLinksText.includes('alternate'), `Fast Fetch RFC 8288 Link headers missing rel=alternate: ${fastLinksText}`);
    assert(fastOutText.includes('#'), `Fast Fetch markdown preview missing heading: ${fastOutText.slice(0, 120)}`);
    await page.locator('#gkFastSessionListBtn').click();
    await page.waitForTimeout(100);
    const fastSessText = await page.locator('#gkFastSessionMeta').innerText();
    assert(fastSessText.includes('demo-jar'), `Fast Fetch session list missing demo-jar: ${fastSessText}`);
    await page.locator('#gkFastSessionClearBtn').click();
    await page.waitForTimeout(100);

    await page.locator('#gkInpageToggleBtn').click();
    await page.waitForTimeout(120);
    const inpageStatus = await page.locator('#gkInpageStatus').innerText();
    assert(inpageStatus.includes('ON') || inpageStatus.includes('OFF'), `In-Page DevTools status did not update: ${inpageStatus}`);
    await page.locator('#gkMirrorRunBtn').click();
    await page.waitForTimeout(140);
    const mirrorText = await page.locator('#gkMirrorOut').innerText();
    assert(mirrorText.includes('sha256:'), `Forensic site mirror did not render asset SHA-256: ${mirrorText.slice(0, 140)}`);
    await page.locator('#gkPumpRunBtn').click();
    await page.waitForTimeout(120);
    const pumpText = await page.locator('#gkPumpOut').innerText();
    assert(pumpText.includes('epoch='), `Time-freeze pump did not render epoch: ${pumpText}`);
    await page.locator('#gkDialogAcceptBtn').click();
    await page.waitForTimeout(120);
    const dlgText = await page.locator('#gkDialogOut').innerText();
    assert(dlgText.includes('accepted'), `Dialog handler did not confirm acceptance: ${dlgText}`);
    await page.locator('#gkDiffCapA').click();
    await page.waitForTimeout(120);
    await page.locator('#gkDiffCapB').click();
    await page.waitForTimeout(120);
    await page.locator('#gkDiffCompareBtn').click();
    await page.waitForTimeout(140);
    const diffText = (await page.locator('#gkDiffOut').innerText()).trim();
    assert(diffText.length > 5, `Visual pixel diff did not render report in #gkDiffOut`);

    // Wave 5: WebDriver BiDi status & raw RPC card
    assert((await page.locator('#gkBidiCard').count()) === 1, 'Geek Page tab missing #gkBidiCard');
    await page.locator('#gkBidiStatusBtn').click();
    await page.waitForTimeout(120);
    const bidiOutStatus = await page.locator('#gkBidiOut').innerText();
    assert(bidiOutStatus.includes('protocol'), `BiDi status did not populate #gkBidiOut: ${bidiOutStatus.slice(0, 140)}`);
    await page.locator('#gkBidiMethod').fill('session.status');
    await page.locator('#gkBidiRunBtn').click();
    await page.waitForTimeout(120);
    const bidiOutRaw = await page.locator('#gkBidiOut').innerText();
    assert(bidiOutRaw.includes('"ready": true'), `BiDi raw RPC did not return ready:true: ${bidiOutRaw.slice(0, 140)}`);
    assertDesktopGeometry(await measureShellGeometry(page), 'min-860x580/wave5-geek-page');

    await page.locator('[data-gk-tab="proxy"]').click();
    await page.waitForTimeout(160);
    assert((await page.locator('#gkExportHarBtn').count()) === 1, 'Geek Proxy tab missing #gkExportHarBtn');
    await page.locator('#gkSaveHostsBtn').click();
    await page.waitForTimeout(100);
    await page.locator('#gkSaveLatencyBtn').click();
    await page.waitForTimeout(100);
    await page.locator('[data-gk-res-block="image"]').check();
    await page.locator('#gkSaveResourceBlockBtn').click();
    await page.waitForTimeout(100);
    await page.locator('#gkSsrfToggle').check();
    await page.locator('#gkSsrfCidrs').fill('10.0.0.0/8');
    await page.locator('#gkSaveSsrfBtn').click();
    await page.waitForTimeout(100);
    // Wave 5: Live EasyList & Per-Host Rate Limit
    assert((await page.locator('#gkProxyWave5Panel').count()) === 1, 'Geek Proxy tab missing #gkProxyWave5Panel');
    await page.locator('#gkEasylistEnabled').check();
    await page.locator('#gkEasylistRules').fill('||ads.example^');
    await page.locator('#gkSaveEasylistBtn').click();
    await page.waitForTimeout(100);
    await page.locator('#gkRateLimitMs').fill('150');
    await page.locator('#gkRateLimitBurst').fill('4');
    await page.locator('#gkSaveRateLimitBtn').click();
    await page.waitForTimeout(100);
    assertDesktopGeometry(await measureShellGeometry(page), 'min-860x580/wave5-geek-proxy');

    await page.locator('[data-gk-tab="process"]').click();
    await page.waitForTimeout(160);
    assert((await page.locator('#gkMetricsBar').count()) === 1, 'Geek Process tab missing #gkMetricsBar');
    await page.locator('#gkExtractStringsBtn').click();
    await page.waitForTimeout(160);
    const strJumpCount = await page.locator('[data-str-jump-hex]').count();
    assert(strJumpCount > 0, 'Expected extracted strings with Jump to Hex buttons');
    await page.locator('[data-str-jump-hex]').first().click();
    await page.waitForTimeout(140);
    const hexText = await page.locator('#gkHexOut').innerText();
    assert(hexText.includes('HEX:'), `Jump to Hex from extracted strings did not populate #gkHexOut: ${hexText}`);
    assertDesktopGeometry(await measureShellGeometry(page), 'min-860x580/wave3-geek');

    // 4e-4b: Open Access CDP Gateway + --tools MCP Preset + $AVK_* Env Keys
    await page.locator('#sidenav button[data-nav-view="openAccess"]').click();
    await page.waitForTimeout(180);
    const gwText = await page.locator('#oaGatewayPanel').innerText();
    assert(gwText.includes('/cdp/avk-agent-01'), `Open Access CDP Gateway missing /cdp/avk-agent-01: ${gwText.slice(0, 140)}`);
    const fullPresetLabel = await page.locator('#oaMcpToolsPreset option[value="full"]').innerText();
    assert(fullPresetLabel.includes('108'), `Expected Full (108) MCP preset label, got "${fullPresetLabel}"`);
    await page.locator('#oaMcpToolsPreset').selectOption('agent_core');
    await page.waitForTimeout(100);
    const oaMcpText = await page.locator('#oaMcpCode').innerText();
    assert(
      oaMcpText.includes('--tools') && oaMcpText.includes('avk_page_markdown'),
      `Open Access MCP --tools preset did not update #oaMcpCode: ${oaMcpText}`
    );
    await page.locator('#oaMcpToolsPreset').selectOption('fast_fetch');
    await page.waitForTimeout(100);
    const oaFastText = await page.locator('#oaMcpCode').innerText();
    assert(oaFastText.includes('--tools') && oaFastText.includes('fast'), `Fast Fetch preset mismatch: ${oaFastText}`);
    await page.locator('#oaMcpToolsPreset').selectOption('firefox_bidi');
    await page.waitForTimeout(100);
    const oaBidiText = await page.locator('#oaMcpCode').innerText();
    assert(oaBidiText.includes('--tools') && oaBidiText.includes('bidi'), `Firefox BiDi preset mismatch: ${oaBidiText}`);
    await page.locator('#oaMcpToolsPreset').selectOption('custom');
    await page.waitForTimeout(100);
    assert(await page.locator('#oaMcpToolsCustom').isVisible(), 'Expected #oaMcpToolsCustom visible in custom preset');
    const collabText = await page.locator('#oaSessionCollabCard').innerText();
    assert(
      collabText.includes('Mcp-Session-Id') && collabText.includes('structuredContent.page_state'),
      `Open Access missing Mcp-Session-Id collaboration snippet: ${collabText.slice(0, 160)}`
    );
    const envKeysText = await page.locator('#oaEnvKeysPanel').innerText();
    assert(envKeysText.includes('$AVK_'), `Open Access $AVK_* env keys panel missing key badges: ${envKeysText.slice(0, 120)}`);
    assertDesktopGeometry(await measureShellGeometry(page), 'min-860x580/wave5-open-access');

    // 4e-5: Settings Capture Protection + Offline Doctor + MCP Config Generator
    await page.locator('#sidenav button[data-nav-view="settings"]').click();
    await page.waitForTimeout(180);
    assert((await page.locator('#stCaptureProtCard').count()) === 1, 'Settings missing #stCaptureProtCard');
    await page.locator('[data-set-cap-prot="exclude_transparent"]').click();
    await page.waitForTimeout(120);
    await page.locator('[data-set-cap-prot="monitor_black"]').click();
    await page.waitForTimeout(120);
    await page.locator('[data-set-cap-prot="none"]').click();
    await page.waitForTimeout(120);
    assert((await page.locator('#stDoctorCard').count()) === 1, 'Settings missing #stDoctorCard');
    await page.locator('#stRunDoctorBtn').click();
    await page.waitForTimeout(160);
    const docCheckCount = await page.locator('#stDoctorList [data-doctor-check]').count();
    assert(docCheckCount >= 7, `Expected >= 7 offline doctor checks in #stDoctorList, got ${docCheckCount}`);

    await page.locator('#stMcpClient').selectOption('cursor');
    await page.locator('#stMcpTier').selectOption('admin');
    await page.waitForTimeout(100);
    const mcpSnippet = await page.locator('#stMcpCode').innerText();
    assert(
      mcpSnippet.includes('--stdio') && mcpSnippet.includes('admin') && mcpSnippet.includes('http://127.0.0.1:17890'),
      `Settings MCP snippet mismatch: ${mcpSnippet}`
    );
    await page.locator('#stCopyMcpBtn').click();
    await page.waitForTimeout(100);
    assertDesktopGeometry(await measureShellGeometry(page), 'min-860x580/wave4-settings');
    console.log('[PASS] Interactive Smoke Checks @ 860x580 (Wave 3 + Wave 4 + Wave 5 Route-A: Avatars EasyList/RateLimit, Kernels BiDi Matrix, Geek AXTree/PageState/ContentNeg/FastFetchLab/BiDi/ProxyEasyList/RateLimit, OpenAccess 108-Tool Presets & Mcp-Session-Id, Settings) PASS');

    // 5. Theme toggle + 8-language switching + English 860x580 geometry check
    const themeBefore = await page.evaluate(() => document.documentElement.getAttribute('data-theme'));
    await page.locator('#btnTheme').click();
    await page.waitForTimeout(120);
    const themeAfter = await page.evaluate(() => document.documentElement.getAttribute('data-theme'));
    assert(themeBefore !== themeAfter, `Theme button did not flip theme (${themeBefore} -> ${themeAfter})`);

    await page.locator('#btnLang').click();
    await page.waitForTimeout(100);
    const langOpts = await page.locator('#langPopover button').count();
    assert(langOpts === 8, `Expected 8 language options in #langPopover, got ${langOpts}`);
    await page.locator('#langPopover button[data-locale="en"]').click();
    await page.waitForTimeout(160);
    const enLang = await page.evaluate(() => ({ lang: document.documentElement.lang, title: document.getElementById('brandTitle')?.innerText }));
    assert(enLang.lang.toLowerCase().startsWith('en'), `Expected en lang after switch, got ${enLang.lang}`);

    // Re-check geometry in English at 860x580 (settings, kernels, open-access, geek)
    const enGeom = await measureShellGeometry(page);
    assertDesktopGeometry(enGeom, 'min-860x580/en/settings');
    await page.locator('#sidenav button[data-nav-view="kernels"]').click();
    await page.waitForTimeout(160);
    assertDesktopGeometry(await measureShellGeometry(page), 'min-860x580/en/kernels');
    await page.locator('#sidenav button[data-nav-view="openAccess"]').click();
    await page.waitForTimeout(160);
    assertDesktopGeometry(await measureShellGeometry(page), 'min-860x580/en/open');
    await page.locator('#sidenav button[data-nav-view="geek"]').click();
    await page.waitForTimeout(160);
    assertDesktopGeometry(await measureShellGeometry(page), 'min-860x580/en/geek');

    await page.locator('#btnLang').click();
    await page.waitForTimeout(100);
    await page.locator('#langPopover button[data-locale="ja"]').click();
    await page.waitForTimeout(150);
    const jaLang = await page.evaluate(() => ({ lang: document.documentElement.lang, workspaceLen: (document.getElementById('workspace')?.innerText || '').trim().length }));
    assert(jaLang.lang.toLowerCase().startsWith('ja') && jaLang.workspaceLen > 40, `Expected ja lang + zh fallback, got ${JSON.stringify(jaLang)}`);
    console.log(`[PASS] Theme (${themeBefore}->${themeAfter}) & 8-lang switch (en=${enLang.lang}, ja=${jaLang.lang}, options=${langOpts}) + EN 860x580 geometry PASS`);

    // 6. Narrow viewport (720x580) drawer check
    await page.setViewportSize({ width: 720, height: 580 });
    await page.waitForTimeout(180);
    const narrowOverflow = await page.evaluate(() => ({
      docScrollW: document.documentElement.scrollWidth,
      vw: window.innerWidth,
      drawerBtnVisible: getComputedStyle(document.getElementById('btnDrawer')).display !== 'none',
    }));
    assert(narrowOverflow.drawerBtnVisible, '#btnDrawer should be visible at 720px width');
    assert(narrowOverflow.docScrollW <= narrowOverflow.vw + 1, `Narrow 720px overflow: ${narrowOverflow.docScrollW} > ${narrowOverflow.vw}`);
    await page.locator('#btnDrawer').click();
    await page.waitForTimeout(260);
    const narrowDrawerRect = await page.evaluate(() => {
      const nav = document.getElementById('sidenav');
      if (!nav || !nav.classList.contains('drawer-open')) return null;
      const r = nav.getBoundingClientRect();
      return { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height };
    });
    assertRectInsideViewport(narrowDrawerRect, 720, 580, 'Narrow #sidenav drawer @ 720x580');
    await page.keyboard.press('Escape');
    await page.waitForTimeout(220);
    console.log(`[PASS] Narrow 720x580 drawer open/close & overflow check PASS: ${fmtRect(narrowDrawerRect)}`);

    // 7. Final error health check
    assert(pageErrors.length === 0, `Page errors after interactions: ${pageErrors.join(' | ')}`);
    const realConsoleErrors = consoleErrors.filter((m) => !m.includes('127.0.0.1:17890') && !m.includes('Failed to fetch'));
    assert(realConsoleErrors.length === 0, `Console errors: ${realConsoleErrors.join(' | ')}`);

    console.log(`=== UI 4D + Bounding-Box Verification PASS (0 errors, 0 overflows, 0 out-of-bounds) ===`);
  } finally {
    if (browser) await browser.close();
    server.close();
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
