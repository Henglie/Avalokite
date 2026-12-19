#!/usr/bin/env node
/**
 * Avalokite v0.0.2 Real-Machine End-to-End Verification Harness (`tools/e2e-v2.mjs`).
 *
 * Strictly uses an isolated temp AVALOKITE_DATA_DIR — NEVER touches user's real browser profiles
 * and NEVER kills processes by image name.
 */

import { spawn, spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import https from 'node:https';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import zlib from 'node:zlib';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, '..');

function findBin(name) {
  const envKey = name === 'avk' ? 'AVK_BIN' : name === 'avk-mcp' ? 'AVK_MCP_BIN' : null;
  if (envKey && process.env[envKey]) {
    const explicit = path.resolve(process.env[envKey]);
    if (!fs.existsSync(explicit)) {
      throw new Error(`Env ${envKey} points to missing binary: ${explicit}`);
    }
    return explicit;
  }
  const candidates = [
    path.join(ROOT, 'target', 'release', `${name}.exe`),
    path.join(ROOT, 'target', 'debug', `${name}.exe`),
  ].filter((p) => fs.existsSync(p));
  if (candidates.length === 0) {
    throw new Error(`Binary not built yet: ${name}.exe`);
  }
  candidates.sort((a, b) => fs.statSync(b).mtimeMs - fs.statSync(a).mtimeMs);
  return candidates[0];
}

function getFreePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.listen(0, '127.0.0.1', () => {
      const { port } = srv.address();
      srv.close(() => resolve(port));
    });
    srv.on('error', reject);
  });
}

async function pumenCall(baseUrl, command, params = {}) {
  const res = await fetch(`${baseUrl}/pumen`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ command, params }),
  });
  const json = await res.json();
  return json;
}

function assert(cond, msg) {
  if (!cond) throw new Error(`ASSERT FAILED: ${msg}`);
}

function crc32(buf) {
  let crc = 0xffffffff;
  for (let i = 0; i < buf.length; i++) {
    crc ^= buf[i];
    for (let j = 0; j < 8; j++) {
      crc = (crc >>> 1) ^ (crc & 1 ? 0xedb88320 : 0);
    }
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function buildStoreZip(entries) {
  const localParts = [];
  const cdParts = [];
  let offset = 0;

  for (const entry of entries) {
    const nameBuf = Buffer.from(entry.name, 'utf8');
    const dataBuf = Buffer.isBuffer(entry.content) ? entry.content : Buffer.from(entry.content, 'utf8');
    const crc = crc32(dataBuf);

    const lfh = Buffer.alloc(30);
    lfh.writeUInt32LE(0x04034b50, 0);
    lfh.writeUInt16LE(20, 4);
    lfh.writeUInt16LE(0x0800, 6);
    lfh.writeUInt16LE(0, 8);
    lfh.writeUInt16LE(0, 10);
    lfh.writeUInt16LE(0, 12);
    lfh.writeUInt32LE(crc, 14);
    lfh.writeUInt32LE(dataBuf.length, 18);
    lfh.writeUInt32LE(dataBuf.length, 22);
    lfh.writeUInt16LE(nameBuf.length, 26);
    lfh.writeUInt16LE(0, 28);

    localParts.push(lfh, nameBuf, dataBuf);

    const cdh = Buffer.alloc(46);
    cdh.writeUInt32LE(0x02014b50, 0);
    cdh.writeUInt16LE(20, 4);
    cdh.writeUInt16LE(20, 6);
    cdh.writeUInt16LE(0x0800, 8);
    cdh.writeUInt16LE(0, 10);
    cdh.writeUInt16LE(0, 12);
    cdh.writeUInt16LE(0, 14);
    cdh.writeUInt32LE(crc, 16);
    cdh.writeUInt32LE(dataBuf.length, 20);
    cdh.writeUInt32LE(dataBuf.length, 24);
    cdh.writeUInt16LE(nameBuf.length, 28);
    cdh.writeUInt16LE(0, 30);
    cdh.writeUInt16LE(0, 32);
    cdh.writeUInt16LE(0, 34);
    cdh.writeUInt16LE(0, 36);
    cdh.writeUInt32LE(0, 38);
    cdh.writeUInt32LE(offset, 42);

    cdParts.push(cdh, nameBuf);
    offset += lfh.length + nameBuf.length + dataBuf.length;
  }

  const cdBuf = Buffer.concat(cdParts);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(entries.length, 8);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(cdBuf.length, 12);
  eocd.writeUInt32LE(offset, 16);
  eocd.writeUInt16LE(0, 20);

  return Buffer.concat([...localParts, cdBuf, eocd]);
}

function wrapAsCrx3(zipBuf) {
  const protoHeader = Buffer.from([0x82, 0xf1, 0x04, 0x04, 0xde, 0xad, 0xbe, 0xef]);
  const head = Buffer.alloc(12);
  head.write('Cr24', 0, 'ascii');
  head.writeUInt32LE(3, 4);
  head.writeUInt32LE(protoHeader.length, 8);
  return Buffer.concat([head, protoHeader, zipBuf]);
}

function derLen(len) {
  if (len < 0x80) return Buffer.from([len]);
  const bytes = [];
  let n = len;
  while (n > 0) {
    bytes.unshift(n & 0xff);
    n >>= 8;
  }
  return Buffer.from([0x80 | bytes.length, ...bytes]);
}

function derTag(tag, content) {
  const buf = Buffer.isBuffer(content) ? content : Buffer.concat(content);
  return Buffer.concat([Buffer.from([tag]), derLen(buf.length), buf]);
}

function derSeq(items) {
  return derTag(0x30, items);
}

function derSet(items) {
  return derTag(0x31, items);
}

function derInt(bufOrNum) {
  let b;
  if (typeof bufOrNum === 'number') {
    if (bufOrNum === 0) {
      b = Buffer.from([0]);
    } else {
      const arr = [];
      let n = bufOrNum;
      while (n > 0) {
        arr.unshift(n & 0xff);
        n >>= 8;
      }
      b = Buffer.from(arr);
    }
  } else {
    b = Buffer.from(bufOrNum);
  }
  while (b.length > 1 && b[0] === 0 && (b[1] & 0x80) === 0) {
    b = b.subarray(1);
  }
  if (b[0] & 0x80) {
    b = Buffer.concat([Buffer.from([0x00]), b]);
  }
  return derTag(0x02, b);
}

function derOid(dotStr) {
  const parts = dotStr.split('.').map(Number);
  const out = [parts[0] * 40 + parts[1]];
  for (let i = 2; i < parts.length; i++) {
    let v = parts[i];
    if (v === 0) {
      out.push(0);
    } else {
      const enc = [];
      while (v > 0) {
        enc.unshift(v & 0x7f);
        v >>>= 7;
      }
      for (let j = 0; j < enc.length - 1; j++) enc[j] |= 0x80;
      out.push(...enc);
    }
  }
  return derTag(0x06, Buffer.from(out));
}

function derUtcTime(date) {
  const pad = (n) => String(n).padStart(2, '0');
  const s =
    String(date.getUTCFullYear() % 100).padStart(2, '0') +
    pad(date.getUTCMonth() + 1) +
    pad(date.getUTCDate()) +
    pad(date.getUTCHours()) +
    pad(date.getUTCMinutes()) +
    pad(date.getUTCSeconds()) +
    'Z';
  return derTag(0x17, Buffer.from(s, 'ascii'));
}

function generateSelfSignedLoopbackCert() {
  const { publicKey, privateKey } = crypto.generateKeyPairSync('rsa', { modulusLength: 2048 });
  const spkiDer = publicKey.export({ type: 'spki', format: 'der' });
  const keyPem = privateKey.export({ type: 'pkcs8', format: 'pem' });

  const sigAlg = derSeq([derOid('1.2.840.113549.1.1.11'), Buffer.from([0x05, 0x00])]);
  const cnName = derSeq([
    derSet([derSeq([derOid('2.5.4.3'), derTag(0x0c, Buffer.from('127.0.0.1', 'utf8'))])]),
  ]);
  const now = new Date();
  const validity = derSeq([
    derUtcTime(new Date(now.getTime() - 24 * 3600 * 1000)),
    derUtcTime(new Date(now.getTime() + 365 * 24 * 3600 * 1000)),
  ]);
  const sanSeq = derSeq([
    derTag(0x87, Buffer.from([127, 0, 0, 1])),
    derTag(0x82, Buffer.from('localhost', 'ascii')),
  ]);
  const sanExt = derSeq([derOid('2.5.29.17'), derTag(0x04, sanSeq)]);
  const extensions = derTag(0xa3, [derSeq([sanExt])]);

  const serial = crypto.randomBytes(8);
  serial[0] &= 0x7f;
  if (serial[0] === 0) serial[0] = 1;

  const tbs = derSeq([
    derTag(0xa0, [derInt(2)]),
    derInt(serial),
    sigAlg,
    cnName,
    validity,
    cnName,
    spkiDer,
    extensions,
  ]);
  const sig = crypto.createSign('sha256').update(tbs).sign(privateKey);
  const certDer = derSeq([
    tbs,
    sigAlg,
    derTag(0x03, Buffer.concat([Buffer.from([0x00]), sig])),
  ]);
  const b64 = certDer.toString('base64').match(/.{1,64}/g).join('\n');
  const certPem = `-----BEGIN CERTIFICATE-----\n${b64}\n-----END CERTIFICATE-----\n`;
  return { key: keyPem, cert: certPem };
}

function makePngChunk(type, data) {
  const typeBuf = Buffer.from(type, 'ascii');
  const lenBuf = Buffer.alloc(4);
  lenBuf.writeUInt32BE(data.length, 0);
  const crcBuf = Buffer.alloc(4);
  crcBuf.writeUInt32BE(crc32(Buffer.concat([typeBuf, data])), 0);
  return Buffer.concat([lenBuf, typeBuf, data, crcBuf]);
}

function makeSolidPng(width, height, r, g, b) {
  const sig = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 2; // RGB
  const raw = Buffer.alloc(height * (1 + width * 3));
  for (let y = 0; y < height; y++) {
    const rowOff = y * (1 + width * 3);
    raw[rowOff] = 0; // filter none
    for (let x = 0; x < width; x++) {
      const px = rowOff + 1 + x * 3;
      raw[px] = r;
      raw[px + 1] = g;
      raw[px + 2] = b;
    }
  }
  const idat = zlib.deflateSync(raw);
  return Buffer.concat([
    sig,
    makePngChunk('IHDR', ihdr),
    makePngChunk('IDAT', idat),
    makePngChunk('IEND', Buffer.alloc(0)),
  ]);
}

function rawWsUpgradeProbe(port, wsPath, extraHeaders = {}) {
  return new Promise((resolve, reject) => {
    const sock = net.connect(port, '127.0.0.1');
    const key = crypto.randomBytes(16).toString('base64');
    const lines = [
      `GET ${wsPath} HTTP/1.1`,
      `Host: 127.0.0.1:${port}`,
      'Upgrade: websocket',
      'Connection: Upgrade',
      `Sec-WebSocket-Key: ${key}`,
      'Sec-WebSocket-Version: 13',
      ...Object.entries(extraHeaders).map(([k, v]) => `${k}: ${v}`),
      '',
      '',
    ];
    let buf = Buffer.alloc(0);
    const timer = setTimeout(() => {
      sock.destroy();
      reject(new Error(`WS upgrade probe timed out for ${wsPath}`));
    }, 6000);
    sock.on('connect', () => sock.write(lines.join('\r\n')));
    sock.on('data', (chunk) => {
      buf = Buffer.concat([buf, chunk]);
      const idx = buf.indexOf('\r\n\r\n');
      if (idx !== -1) {
        clearTimeout(timer);
        const head = buf.subarray(0, idx).toString('utf8');
        const firstLine = head.split('\r\n')[0] || '';
        const m = /HTTP\/1\.[01]\s+(\d+)/.exec(firstLine);
        const status = m ? Number(m[1]) : 0;
        const rest = buf.subarray(idx + 4);
        resolve({ status, head, sock, rest });
      }
    });
    sock.on('error', (err) => {
      clearTimeout(timer);
      reject(err);
    });
  });
}

function encodeClientWsTextFrame(text) {
  const payload = Buffer.from(text, 'utf8');
  const mask = crypto.randomBytes(4);
  let header;
  if (payload.length < 126) {
    header = Buffer.from([0x81, 0x80 | payload.length]);
  } else if (payload.length < 65536) {
    header = Buffer.alloc(4);
    header[0] = 0x81;
    header[1] = 0x80 | 126;
    header.writeUInt16BE(payload.length, 2);
  } else {
    throw new Error('WS test frame too large');
  }
  const masked = Buffer.alloc(payload.length);
  for (let i = 0; i < payload.length; i++) {
    masked[i] = payload[i] ^ mask[i & 3];
  }
  return Buffer.concat([header, mask, masked]);
}

function wsCdpEvaluate(port, wsPath, expression) {
  return new Promise(async (resolve, reject) => {
    let sock = null;
    try {
      const up = await rawWsUpgradeProbe(port, wsPath);
      sock = up.sock;
      if (up.status !== 101) {
        sock.destroy();
        reject(new Error(`Expected HTTP 101 Switching Protocols, got ${up.status}: ${up.head}`));
        return;
      }
      let buf = up.rest;
      const timer = setTimeout(() => {
        sock.destroy();
        reject(new Error('Timed out waiting for CDP Runtime.evaluate WS frame'));
      }, 6000);

      const tryParseFrames = () => {
        while (buf.length >= 2) {
          const b0 = buf[0];
          const b1 = buf[1];
          const opcode = b0 & 0x0f;
          let len = b1 & 0x7f;
          let offset = 2;
          if (len === 126) {
            if (buf.length < 4) return;
            len = buf.readUInt16BE(2);
            offset = 4;
          } else if (len === 127) {
            if (buf.length < 10) return;
            len = Number(buf.readBigUInt64BE(2));
            offset = 10;
          }
          if (buf.length < offset + len) return;
          const payload = buf.subarray(offset, offset + len);
          buf = buf.subarray(offset + len);
          if (opcode === 0x01) {
            const msg = JSON.parse(payload.toString('utf8'));
            if (msg.id === 1) {
              clearTimeout(timer);
              sock.destroy();
              resolve(msg);
              return;
            }
          } else if (opcode === 0x08) {
            clearTimeout(timer);
            sock.destroy();
            reject(new Error('WebSocket closed before CDP response'));
            return;
          }
        }
      };

      sock.on('data', (chunk) => {
        buf = Buffer.concat([buf, chunk]);
        tryParseFrames();
      });
      sock.on('error', (err) => {
        clearTimeout(timer);
        reject(err);
      });

      const req = JSON.stringify({
        id: 1,
        method: 'Runtime.evaluate',
        params: { expression, returnByValue: true },
      });
      sock.write(encodeClientWsTextFrame(req));
      tryParseFrames();
    } catch (err) {
      if (sock) sock.destroy();
      reject(err);
    }
  });
}

function httpViaProxy(proxyPort, targetUrl) {
  return new Promise((resolve, reject) => {
    const req = http.request(
      {
        host: '127.0.0.1',
        port: proxyPort,
        method: 'GET',
        path: targetUrl,
        headers: { Host: new URL(targetUrl).host },
        timeout: 6000,
      },
      (res) => {
        let body = '';
        res.setEncoding('utf8');
        res.on('data', (c) => {
          body += c;
        });
        res.on('end', () => resolve({ status: res.statusCode, headers: res.headers, body }));
      }
    );
    req.on('error', reject);
    req.on('timeout', () => {
      req.destroy(new Error('proxy HTTP request timed out'));
    });
    req.end();
  });
}

const results = [];
async function runCheck(name, fn) {
  const t0 = Date.now();
  try {
    const detail = await fn();
    results.push({ name, status: 'PASS', ms: Date.now() - t0, detail: detail || '' });
    console.log(`[PASS] ${name} (${Date.now() - t0}ms)${detail ? ' — ' + detail : ''}`);
  } catch (err) {
    results.push({ name, status: 'FAIL', ms: Date.now() - t0, detail: String(err.message || err) });
    console.error(`[FAIL] ${name}: ${err.message || err}`);
  }
}

async function waitForHealth(baseUrl, timeoutMs = 10000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const r = await fetch(`${baseUrl}/health`);
      if (r.ok) return await r.json();
    } catch (_) {}
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error(`Timed out waiting for daemon at ${baseUrl}`);
}

async function main() {
  const avkExe = findBin('avk');
  const mcpExe = findBin('avk-mcp');
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'avk-e2e-v2-'));
  const daemonPort = await getFreePort();
  const baseUrl = `http://127.0.0.1:${daemonPort}`;

  console.log(`=== Avalokite v0.0.2 E2E Harness ===`);
  console.log(`avk:     ${avkExe}`);
  console.log(`avk-mcp: ${mcpExe}`);
  console.log(`tmpDir:  ${tmpRoot}`);
  console.log(`daemon:  ${baseUrl}`);

  const demoSecretValue = 'avk_demo_secret_token_2026';
  const daemon = spawn(avkExe, ['--data-dir', tmpRoot, 'daemon', '--port', String(daemonPort), '--tier', 'full_admin'], {
    cwd: ROOT,
    env: {
      ...process.env,
      AVALOKITE_DATA_DIR: tmpRoot,
      AVK_DEMO_SECRET: demoSecretValue,
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });

  let createdAvatarId = null;
  let launchedPid = null;

  try {
    await runCheck('1. Daemon startup & ping version 0.0.2', async () => {
      const h = await waitForHealth(baseUrl);
      assert(h.ok && h.data.version === '0.0.2', `unexpected ping: ${JSON.stringify(h)}`);
      return `version=${h.data.version}, hook_dll=${h.data.hook_dll_available}`;
    });

    await runCheck('2. Kernel discovery (Playwright + installed Windows browsers)', async () => {
      const res = await pumenCall(baseUrl, 'kernel.list');
      assert(res.ok && Array.isArray(res.data) && res.data.length > 0, 'no kernels discovered');
      const names = res.data.map((k) => `${k.source}:${k.name}`);
      return `found ${res.data.length} kernels: ${names.slice(0, 6).join(', ')}`;
    });

    await runCheck('3. Official 4 Presets + Adapter Recipes', async () => {
      const p = await pumenCall(baseUrl, 'preset.list');
      assert(p.ok && p.data.length === 4, `expected 4 presets, got ${JSON.stringify(p)}`);
      const r = await pumenCall(baseUrl, 'recipe.list');
      assert(r.ok && r.data.some((x) => x.id === 'edge-installed') && r.data.some((x) => x.id === 'chrome-installed'), 'missing built-in installed-browser recipes');
      return `presets=4, recipes=${r.data.length}`;
    });

    await runCheck('4. Create headless avatar with Identity JS shield + local micro-proxy rewrite', async () => {
      const created = await pumenCall(baseUrl, 'preset.create', {
        name: 'E2E-Headless-Alpha',
        preset: 'headless',
      });
      assert(created.ok && created.data.id, `create failed: ${JSON.stringify(created)}`);
      const prof = created.data;
      createdAvatarId = prof.id;
      prof.identity.user_agent = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.6778.85 Safari/537.36 AvalokiteE2E/0.0.2';
      prof.identity.hardware_concurrency = 6;
      prof.identity.device_memory_gb = 8;
      prof.identity.timezone = 'Asia/Tokyo';
      prof.identity.font_allowlist = ['Segoe UI', 'Arial'];
      prof.identity.hide_webdriver = true;
      prof.network.use_local_proxy = true;
      prof.network.rewrite_rules = [
        {
          id: 'r-page-1',
          name: 'E2E Page Replace',
          enabled: true,
          url_pattern: '*avk-proxy-test.invalid/hello*',
          set_request_headers: {},
          set_response_headers: { 'X-Avalokite-Proxy': 'active' },
          replace_status: 200,
          replace_content_type: 'text/html; charset=utf-8',
          replace_body: '<!doctype html><html><head><title>AVK_PROXY_PAGE</title></head><body><input id="box" type="text" /><button id="btn" onclick="window.__clicked=true">Go</button></body></html>',
        },
      ];
      const saved = await pumenCall(baseUrl, 'avatar.upsert', { profile: prof });
      assert(saved.ok, `upsert failed: ${JSON.stringify(saved)}`);
      return `avatar_id=${createdAvatarId}`;
    });

    await runCheck('5. Launch real Chromium avatar + verify CDP Identity/Timezone/Font-Shield/Proxy-Page', async () => {
      const launched = await pumenCall(baseUrl, 'avatar.launch', { id: createdAvatarId });
      assert(launched.ok && launched.data.running && launched.data.cdp_port > 0, `launch failed: ${JSON.stringify(launched)}`);
      launchedPid = launched.data.pid;
      assert(launched.data.local_proxy_port > 0, 'local micro-proxy did not start');

      // Navigate to proxy-replaced URL (zero external internet required!)
      const nav = await pumenCall(baseUrl, 'tab.navigate', {
        id: createdAvatarId,
        url: 'http://avk-proxy-test.invalid/hello',
      });
      assert(nav.ok, `navigate failed: ${JSON.stringify(nav)}`);
      await new Promise((r) => setTimeout(r, 800));

      const ev = await pumenCall(baseUrl, 'debug.eval', {
        id: createdAvatarId,
        expression: `({
          title: document.title,
          cores: navigator.hardwareConcurrency,
          webdriver: navigator.webdriver,
          tz: Intl.DateTimeFormat().resolvedOptions().timeZone,
          ua: navigator.userAgent,
          fakeFontBlocked: document.fonts ? document.fonts.check('14px "NonExistentSecretFont999"') : false
        })`,
      });
      assert(ev.ok && ev.data && ev.data.value, `eval failed: ${JSON.stringify(ev)}`);
      const v = ev.data.value;
      assert(v.title === 'AVK_PROXY_PAGE', `proxy page replace mismatch: ${v.title}`);
      assert(v.cores === 6, `hardwareConcurrency expected 6 got ${v.cores}`);
      assert(v.webdriver === false, `webdriver expected false got ${v.webdriver}`);
      assert(v.tz === 'Asia/Tokyo', `timezone expected Asia/Tokyo got ${v.tz}`);
      assert(String(v.ua).includes('AvalokiteE2E/0.0.2'), `UA mismatch: ${v.ua}`);
      assert(v.fakeFontBlocked === false, `font allowlist check failed`);
      return `pid=${launchedPid}, cdp=${launched.data.cdp_port}, proxy=${launched.data.local_proxy_port}, tz=${v.tz}, cores=${v.cores}`;
    });

    await runCheck('6. Live Cookie inject/read, Agent non-stealing input, Screenshot & Page Replace', async () => {
      const setC = await pumenCall(baseUrl, 'cookie.set', {
        id: createdAvatarId,
        cookie: {
          name: 'avk_session',
          value: 'tok_002_ok',
          url: 'http://avk-proxy-test.invalid/',
        },
      });
      assert(setC.ok && setC.data.injected === 1, `cookie.set failed: ${JSON.stringify(setC)}`);

      const listC = await pumenCall(baseUrl, 'cookie.list', { id: createdAvatarId });
      assert(listC.ok && listC.data.some((c) => c.name === 'avk_session' && c.value === 'tok_002_ok'), 'cookie roundtrip missing');

      // Focus input via JS then test non-stealing CDP Input.insertText
      await pumenCall(baseUrl, 'debug.eval', { id: createdAvatarId, expression: 'document.getElementById("box").focus()' });
      const typed = await pumenCall(baseUrl, 'agent.type', { id: createdAvatarId, text: 'hello_agent_002' });
      assert(typed.ok, `agent.type failed: ${JSON.stringify(typed)}`);
      const boxVal = await pumenCall(baseUrl, 'debug.eval', { id: createdAvatarId, expression: 'document.getElementById("box").value' });
      assert(boxVal.ok && boxVal.data.value === 'hello_agent_002', `agent.type readback failed: ${JSON.stringify(boxVal)}`);

      // Real PNG screenshot
      const shot = await pumenCall(baseUrl, 'debug.screenshot', { id: createdAvatarId, format: 'png' });
      assert(shot.ok && typeof shot.data.base64 === 'string' && shot.data.base64.startsWith('iVBORw0KGgo'), 'invalid PNG screenshot');

      // Live page content replacement via CDP Page.setDocumentContent
      const rep = await pumenCall(baseUrl, 'debug.replace_page', {
        id: createdAvatarId,
        html: '<!doctype html><html><head><title>GEEK_REPLACED</title></head><body><h1>OK</h1></body></html>',
      });
      assert(rep.ok, `replace_page failed: ${JSON.stringify(rep)}`);
      const t2 = await pumenCall(baseUrl, 'debug.eval', { id: createdAvatarId, expression: 'document.title' });
      assert(t2.ok && t2.data.value === 'GEEK_REPLACED', `replace_page title mismatch: ${JSON.stringify(t2)}`);

      return `cookie=ok, agent.type=ok, png_b64_len=${shot.data.base64.length}, replace_page=ok`;
    });

    await runCheck('7. Semantic Snapshot Freeze/Restore + Process Tree/Suspend/Resume/Modules/MemoryMap', async () => {
      const snap = await pumenCall(baseUrl, 'snapshot.freeze', {
        id: createdAvatarId,
        name: 'e2e-freeze-1',
        include_files: false,
      });
      assert(snap.ok && snap.data.cookie_count >= 1, `freeze failed: ${JSON.stringify(snap)}`);
      const snapId = snap.data.id;

      // Delete cookie then restore snapshot
      await pumenCall(baseUrl, 'cookie.delete', { id: createdAvatarId, name: 'avk_session', url: 'http://avk-proxy-test.invalid/' });
      const rest = await pumenCall(baseUrl, 'snapshot.restore', { snapshot_id: snapId });
      assert(rest.ok && rest.data.cdp.cookies_restored >= 1, `restore failed: ${JSON.stringify(rest)}`);
      const afterC = await pumenCall(baseUrl, 'cookie.list', { id: createdAvatarId });
      assert(afterC.ok && afterC.data.some((c) => c.name === 'avk_session'), 'restored cookie missing');

      // Geek process tree + guarded modules + memory map + suspend/resume
      const procs = await pumenCall(baseUrl, 'debug.procs', { id: createdAvatarId });
      assert(procs.ok && procs.data.length >= 1, `procs empty: ${JSON.stringify(procs)}`);
      const mods = await pumenCall(baseUrl, 'debug.modules', { id: createdAvatarId });
      assert(mods.ok && mods.data.length >= 5, `modules empty: ${JSON.stringify(mods)}`);
      const mmap = await pumenCall(baseUrl, 'debug.memory_map', { id: createdAvatarId, limit: 16 });
      assert(mmap.ok && mmap.data.length >= 1, `memory_map empty: ${JSON.stringify(mmap)}`);

      const sus = await pumenCall(baseUrl, 'debug.suspend', { id: createdAvatarId });
      assert(sus.ok && sus.data.suspended_processes >= 1, `suspend failed: ${JSON.stringify(sus)}`);
      const resm = await pumenCall(baseUrl, 'debug.resume', { id: createdAvatarId });
      assert(resm.ok && resm.data.resumed_processes >= 1, `resume failed: ${JSON.stringify(resm)}`);

      return `snap_cookies=${snap.data.cookie_count}, procs=${procs.data.length}, mods=${mods.data.length}, regions=${mmap.data.length}`;
    });

    await runCheck('8. Fajuan encrypted pack export/import + Component Swap + Protocol Route', async () => {
      const packFile = path.join(tmpRoot, 'e2e.avpack');
      const exp = await pumenCall(baseUrl, 'pack.export', {
        id: createdAvatarId,
        out_path: packFile,
        password: 'pw-002-e2e',
        include_home_files: false,
      });
      assert(exp.ok && exp.data.encrypted === true && fs.existsSync(packFile), `pack.export failed: ${JSON.stringify(exp)}`);

      const bad = await pumenCall(baseUrl, 'pack.import', { pack_path: packFile, password: 'wrong' });
      assert(!bad.ok, 'wrong password should fail');

      const imp = await pumenCall(baseUrl, 'pack.import', { pack_path: packFile, password: 'pw-002-e2e' });
      assert(imp.ok && imp.data.avatar && imp.data.has_semantic_cookies >= 1, `pack.import failed: ${JSON.stringify(imp)}`);

      // Route rule + dispatch test (ask_chooser for demo://)
      const r = await pumenCall(baseUrl, 'route.upsert', {
        name: 'Demo Link Chooser',
        scheme: 'demo',
        host_pattern: '*',
        path_pattern: '*',
        action: 'ask',
        enabled: true,
        priority: 10,
      });
      assert(r.ok, `route.upsert failed: ${JSON.stringify(r)}`);
      const disp = await pumenCall(baseUrl, 'route.dispatch', { url: 'demo://open/demo' });
      assert(disp.ok && disp.data.action === 'ask_chooser' && disp.data.candidates.length >= 2, `dispatch failed: ${JSON.stringify(disp)}`);

      return `pack_bytes=${fs.statSync(packFile).size}, imported_cookies=${imp.data.has_semantic_cookies}, route=ask_chooser`;
    });

    await runCheck('9. Stop avatar & verify clean PID tree termination', async () => {
      const st = await pumenCall(baseUrl, 'avatar.stop', { id: createdAvatarId });
      assert(st.ok, `stop failed: ${JSON.stringify(st)}`);
      await new Promise((r) => setTimeout(r, 400));
      const states = await pumenCall(baseUrl, 'runtime.states');
      assert(states.ok && states.data.length === 0, `expected 0 running avatars, got ${JSON.stringify(states)}`);
      return `stopped pid=${launchedPid}, active=0`;
    });

    await runCheck('10. CLI (`avk.exe`) + MCP Server (`avk-mcp.exe --stdio`) + JS & Python SDK live checks', async () => {
      const cliPing = spawnSync(avkExe, ['--json', '--server', baseUrl, 'ping'], { encoding: 'utf8' });
      assert(cliPing.status === 0 && cliPing.stdout.includes('"0.0.2"'), `CLI ping failed: ${cliPing.stdout} ${cliPing.stderr}`);

      // MCP stdio JSON-RPC test (ReadOnly tier must allow avk_ping and deny avk_eval_js)
      const mcpInput = [
        JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'initialize', params: { protocolVersion: '2024-11-05', clientInfo: { name: 'e2e', version: '1' }, capabilities: {} } }),
        JSON.stringify({ jsonrpc: '2.0', id: 2, method: 'tools/list', params: {} }),
        JSON.stringify({ jsonrpc: '2.0', id: 3, method: 'tools/call', params: { name: 'avk_ping', arguments: {} } }),
        JSON.stringify({ jsonrpc: '2.0', id: 4, method: 'tools/call', params: { name: 'avk_eval_js', arguments: { id: 'x', expression: '1+1' } } }),
        JSON.stringify({ jsonrpc: '2.0', id: 5, method: 'tools/call', params: { name: 'avk_debug_extract_strings', arguments: { avatar_id: 'x' } } }),
      ].join('\n') + '\n';

      const mcpRun = spawnSync(mcpExe, ['--stdio', '--tier', 'readonly', '--pumen-url', baseUrl], {
        input: mcpInput,
        encoding: 'utf8',
        timeout: 10000,
      });
      assert(mcpRun.status === 0, `avk-mcp exited ${mcpRun.status}: ${mcpRun.stderr}`);
      const lines = mcpRun.stdout.trim().split(/\r?\n/).map((l) => JSON.parse(l));
      assert(lines.length >= 5, `expected 5 MCP replies, got ${lines.length}`);
      assert(lines[1].result.tools.length === 108, `expected 108 MCP tools, got ${lines[1].result.tools.length}`);
      assert(JSON.stringify(lines[2].result).includes('0.0.2'), 'MCP avk_ping missing version');
      assert(lines[3].result.isError === true || lines[3].error, 'MCP readonly failed to block avk_eval_js');
      assert(lines[4].result.isError === true || lines[4].error, 'MCP readonly failed to block avk_debug_extract_strings');

      // Live JS SDK & Python SDK tests against running daemon
      const jsSdk = spawnSync(process.execPath, [path.join(ROOT, 'sdk', 'js', 'test.mjs')], {
        env: { ...process.env, AVK_LIVE_URL: baseUrl },
        encoding: 'utf8',
      });
      assert(jsSdk.status === 0, `JS SDK test failed: ${jsSdk.stdout} ${jsSdk.stderr}`);

      const pySdk = spawnSync('py', ['-3.11', path.join(ROOT, 'sdk', 'python', 'test_sdk.py')], {
        env: { ...process.env, AVK_LIVE_URL: baseUrl },
        encoding: 'utf8',
      });
      assert(pySdk.status === 0, `Python SDK test failed: ${pySdk.stdout} ${pySdk.stderr}`);

      return `CLI=ok, MCP_tools=${lines[1].result.tools.length} (readonly_gate=ok), JS_SDK=ok, PY_SDK=ok`;
    });

    await runCheck('11. Identity Verify + Agent DOM/Act + Netscape Cookies + Bookmarks + Library + Discover Profiles', async () => {
      // Relaunch avatar so live identity preload scripts and proxy page (#box, #btn) are active
      const launched = await pumenCall(baseUrl, 'avatar.launch', { id: createdAvatarId });
      assert(launched.ok && launched.data.running && launched.data.cdp_port > 0, `relaunch failed: ${JSON.stringify(launched)}`);
      const nav = await pumenCall(baseUrl, 'tab.navigate', {
        id: createdAvatarId,
        url: 'http://avk-proxy-test.invalid/hello',
      });
      assert(nav.ok, `navigate failed: ${JSON.stringify(nav)}`);
      await new Promise((r) => setTimeout(r, 800));

      // 1) identity.verify
      const ver = await pumenCall(baseUrl, 'identity.verify', { id: createdAvatarId });
      assert(
        ver.ok && ver.data && ver.data.passed >= 4 && ver.data.diff === 0,
        `identity.verify failed: ${JSON.stringify(ver)}`
      );

      // 2) agent.dom_snapshot + agent.act (#box type & #btn click -> window.__clicked === true)
      const dom = await pumenCall(baseUrl, 'agent.dom_snapshot', {
        id: createdAvatarId,
        max_nodes: 50,
      });
      assert(dom.ok && Array.isArray(dom.data.nodes) && dom.data.nodes.length >= 2, `dom_snapshot failed: ${JSON.stringify(dom)}`);
      const boxNode = dom.data.nodes.find((n) => n.tag === 'input');
      const btnNode = dom.data.nodes.find((n) => n.tag === 'button');
      assert(boxNode && boxNode.ref_id && btnNode && btnNode.ref_id, `missing #box/#btn ref_ids: ${JSON.stringify(dom.data.nodes)}`);

      const actType = await pumenCall(baseUrl, 'agent.act', {
        id: createdAvatarId,
        target: boxNode.ref_id,
        action: 'type',
        text: 'ref_typed_002',
      });
      assert(actType.ok && actType.data.ok === true, `agent.act type failed: ${JSON.stringify(actType)}`);

      const actClick = await pumenCall(baseUrl, 'agent.act', {
        id: createdAvatarId,
        target: btnNode.ref_id,
        action: 'click',
      });
      assert(actClick.ok && actClick.data.ok === true, `agent.act click failed: ${JSON.stringify(actClick)}`);

      const domCheck = await pumenCall(baseUrl, 'debug.eval', {
        id: createdAvatarId,
        expression: '({ val: document.getElementById("box").value, clicked: window.__clicked === true })',
      });
      assert(
        domCheck.ok && domCheck.data.value.val === 'ref_typed_002' && domCheck.data.value.clicked === true,
        `agent.act DOM readback failed: ${JSON.stringify(domCheck)}`
      );

      // 3) cookie.export_netscape & cookie.import_netscape
      await pumenCall(baseUrl, 'cookie.set', {
        id: createdAvatarId,
        cookie: { name: 'avk_ns_orig', value: 'v_orig', url: 'http://avk-proxy-test.invalid/' },
      });
      const nsExp = await pumenCall(baseUrl, 'cookie.export_netscape', { id: createdAvatarId });
      assert(
        nsExp.ok && nsExp.data.count >= 1 && nsExp.data.text.includes('avk_ns_orig'),
        `cookie.export_netscape failed: ${JSON.stringify(nsExp)}`
      );
      const nsImp = await pumenCall(baseUrl, 'cookie.import_netscape', {
        id: createdAvatarId,
        text: 'avk-proxy-test.invalid\tFALSE\t/\tFALSE\t0\tavk_ns_imp\tok_002\n',
      });
      assert(nsImp.ok && nsImp.data.parsed === 1 && nsImp.data.injected === 1, `cookie.import_netscape failed: ${JSON.stringify(nsImp)}`);

      // 4) bookmark.add / list / export_html
      const bmAdd = await pumenCall(baseUrl, 'bookmark.add', {
        id: createdAvatarId,
        folder: 'bookmark_bar/E2E',
        name: 'Avalokite Ref',
        url: 'https://example.org/avk-e2e',
      });
      assert(bmAdd.ok && bmAdd.data.url === 'https://example.org/avk-e2e', `bookmark.add failed: ${JSON.stringify(bmAdd)}`);
      const bmList = await pumenCall(baseUrl, 'bookmark.list', { id: createdAvatarId });
      assert(bmList.ok && bmList.data.some((b) => b.url === 'https://example.org/avk-e2e'), `bookmark.list missing item`);
      const bmHtml = await pumenCall(baseUrl, 'bookmark.export_html', { id: createdAvatarId });
      assert(
        bmHtml.ok && bmHtml.data.count >= 1 && bmHtml.data.html.includes('NETSCAPE-Bookmark-file-1') && bmHtml.data.html.includes('https://example.org/avk-e2e'),
        `bookmark.export_html failed: ${JSON.stringify(bmHtml)}`
      );

      // 5) library.list / library.apply
      const libList = await pumenCall(baseUrl, 'library.list');
      assert(libList.ok && Array.isArray(libList.data) && libList.data.length >= 11, `library.list failed: ${JSON.stringify(libList)}`);
      const libApply = await pumenCall(baseUrl, 'library.apply', {
        avatar_id: createdAvatarId,
        template_id: 'tpl:rewrite:disable-cache',
      });
      assert(
        libApply.ok && libApply.data.network.rewrite_rules.some((r) => r.id === 'tpl:rewrite:disable-cache'),
        `library.apply failed: ${JSON.stringify(libApply)}`
      );

      // 6) takeover.discover_profiles
      const disc = await pumenCall(baseUrl, 'takeover.discover_profiles');
      assert(disc.ok && Array.isArray(disc.data), `takeover.discover_profiles failed: ${JSON.stringify(disc)}`);

      return `id_verify=${ver.data.passed}P/${ver.data.diff}D, refs=${boxNode.ref_id}+${btnNode.ref_id}, clicked=true, ns_cookies=${nsExp.data.count}, bookmarks=${bmList.data.length}, templates=${libList.data.length}, discovered_profiles=${disc.data.length}`;
    });

    await runCheck('12. Snapshot Hot-Freeze/Thaw + Diff + Guarded Memory Search + Pending Link Chooser Queue', async () => {
      // 1) snapshot.hot_freeze + snapshot.hot_thaw + snapshot.diff
      const hf = await pumenCall(baseUrl, 'snapshot.hot_freeze', {
        id: createdAvatarId,
        name: 'e2e-hot-freeze-a',
        include_files: false,
      });
      assert(
        hf.ok && hf.data.snapshot && hf.data.snapshot.id && hf.data.suspended_processes >= 1,
        `snapshot.hot_freeze failed: ${JSON.stringify(hf)}`
      );
      const snapA = hf.data.snapshot.id;

      const ht = await pumenCall(baseUrl, 'snapshot.hot_thaw', { id: createdAvatarId });
      assert(ht.ok && ht.data.resumed_processes >= 1, `snapshot.hot_thaw failed: ${JSON.stringify(ht)}`);
      await new Promise((r) => setTimeout(r, 300));

      // Add a fresh cookie and capture snapshot B to verify snapshot.diff
      await pumenCall(baseUrl, 'cookie.set', {
        id: createdAvatarId,
        cookie: { name: 'avk_diff_cookie', value: 'diff_v2', url: 'http://avk-proxy-test.invalid/' },
      });
      const sfB = await pumenCall(baseUrl, 'snapshot.freeze', {
        id: createdAvatarId,
        name: 'e2e-diff-b',
        include_files: false,
      });
      assert(sfB.ok && sfB.data.id, `snapshot.freeze B failed: ${JSON.stringify(sfB)}`);
      const diff = await pumenCall(baseUrl, 'snapshot.diff', {
        snapshot_a: snapA,
        snapshot_b: sfB.data.id,
      });
      assert(
        diff.ok && diff.data.cookies_added.some((c) => c.name === 'avk_diff_cookie'),
        `snapshot.diff missing added cookie: ${JSON.stringify(diff)}`
      );

      // 2) debug.search_memory (guarded ASCII pattern search on running browser root PID)
      const memHits = await pumenCall(baseUrl, 'debug.search_memory', {
        id: createdAvatarId,
        query: 'This program cannot be run in DOS mode',
        hex_mode: false,
        max_matches: 8,
      });
      assert(
        memHits.ok && Array.isArray(memHits.data) && memHits.data.length >= 1,
        `debug.search_memory returned no matches: ${JSON.stringify(memHits)}`
      );

      // 3) route.pending_list + route.resolve_pending
      const askRule = await pumenCall(baseUrl, 'route.upsert', {
        name: 'E2E Pending Ask Rule',
        scheme: 'http',
        host_pattern: 'avk-proxy-test.invalid',
        path_pattern: '/pending*',
        action: 'ask',
        enabled: true,
        priority: 5,
      });
      assert(askRule.ok, `route.upsert pending ask rule failed: ${JSON.stringify(askRule)}`);

      const disp = await pumenCall(baseUrl, 'route.dispatch', {
        url: 'http://avk-proxy-test.invalid/pending?src=e2e',
      });
      assert(
        disp.ok && disp.data.action === 'ask_chooser' && disp.data.pending_id,
        `route.dispatch did not enqueue pending link: ${JSON.stringify(disp)}`
      );
      const pendingId = disp.data.pending_id;

      const plist = await pumenCall(baseUrl, 'route.pending_list');
      assert(
        plist.ok && Array.isArray(plist.data) && plist.data.some((p) => p.id === pendingId),
        `route.pending_list missing ${pendingId}: ${JSON.stringify(plist)}`
      );

      const resolved = await pumenCall(baseUrl, 'route.resolve_pending', {
        pending_id: pendingId,
        avatar_id: createdAvatarId,
        remember_host_rule: true,
      });
      assert(
        resolved.ok && resolved.data.action === 'opened_in_running_tab' && resolved.data.remembered_rule,
        `route.resolve_pending failed: ${JSON.stringify(resolved)}`
      );

      const plistAfter = await pumenCall(baseUrl, 'route.pending_list');
      assert(
        plistAfter.ok && !plistAfter.data.some((p) => p.id === pendingId),
        `pending link ${pendingId} should have been removed after resolve`
      );

      await pumenCall(baseUrl, 'avatar.stop', { id: createdAvatarId });
      return `hot_freeze_procs=${hf.data.suspended_processes}, hot_thaw_procs=${ht.data.resumed_processes}, diff_added=${diff.data.cookies_added.length}, mem_hits=${memHits.data.length}, pending_resolved=ok`;
    });

    await runCheck('13. Offline Prefs Surgery + Home Deconstruct/Transplant + Batch Clone & Batch Stop', async () => {
      const avARes = await pumenCall(baseUrl, 'preset.create', {
        name: 'E2E-Transplant-A',
        preset: 'headless',
      });
      const avBRes = await pumenCall(baseUrl, 'preset.create', {
        name: 'E2E-Transplant-B',
        preset: 'headless',
      });
      assert(avARes.ok && avARes.data.id, `create A failed: ${JSON.stringify(avARes)}`);
      assert(avBRes.ok && avBRes.data.id, `create B failed: ${JSON.stringify(avBRes)}`);
      const avA = avARes.data.id;
      const avB = avBRes.data.id;

      // 1) prefs.set & prefs.get (full summary + dot_path)
      const pSet = await pumenCall(baseUrl, 'prefs.set', {
        avatar_id: avA,
        patch: {
          homepage: 'https://avalokite.local/e2e-home',
          do_not_track: true,
          spellcheck_enabled: false,
          custom_paths: { 'browser.show_home_button': true },
        },
      });
      assert(
        pSet.ok && pSet.data.exists && pSet.data.homepage === 'https://avalokite.local/e2e-home' && pSet.data.do_not_track === true,
        `prefs.set failed: ${JSON.stringify(pSet)}`
      );

      const pGet = await pumenCall(baseUrl, 'prefs.get', { avatar_id: avA });
      assert(
        pGet.ok && pGet.data.homepage === 'https://avalokite.local/e2e-home' && pGet.data.spellcheck_enabled === false,
        `prefs.get summary failed: ${JSON.stringify(pGet)}`
      );
      const pDot = await pumenCall(baseUrl, 'prefs.get', {
        avatar_id: avA,
        dot_path: 'browser.show_home_button',
      });
      assert(pDot.ok && pDot.data.value === true, `prefs.get dot_path failed: ${JSON.stringify(pDot)}`);

      // Add a bookmark to A so both bookmarks & preferences slices exist
      const bmA = await pumenCall(baseUrl, 'bookmark.add', {
        id: avA,
        folder: 'bookmark_bar',
        name: 'Avalokite Slice A',
        url: 'https://avalokite.local/slice-a',
      });
      assert(bmA.ok, `bookmark.add on A failed: ${JSON.stringify(bmA)}`);

      // 2) home.deconstruct on A
      const decon = await pumenCall(baseUrl, 'home.deconstruct', { avatar_id: avA });
      assert(
        decon.ok && decon.data.engine_guess === 'chromium' && Array.isArray(decon.data.slices),
        `home.deconstruct failed: ${JSON.stringify(decon)}`
      );
      const bmSlice = decon.data.slices.find((s) => s.kind === 'bookmarks');
      const prefSlice = decon.data.slices.find((s) => s.kind === 'preferences');
      assert(bmSlice && bmSlice.exists && prefSlice && prefSlice.exists, `expected bookmarks & preferences slices: ${JSON.stringify(decon.data.slices)}`);

      // 3) home.transplant bookmarks + preferences from A -> B without mutating A
      const tr = await pumenCall(baseUrl, 'home.transplant', {
        source_avatar_id: avA,
        target_avatar_id: avB,
        slices: ['bookmarks', 'preferences'],
      });
      assert(
        tr.ok && tr.data.copied_slices.includes('bookmarks') && tr.data.copied_slices.includes('preferences') && tr.data.files_copied >= 2,
        `home.transplant failed: ${JSON.stringify(tr)}`
      );

      // Verify B received both slices and A remains intact
      const bPrefs = await pumenCall(baseUrl, 'prefs.get', { avatar_id: avB });
      assert(
        bPrefs.ok && bPrefs.data.homepage === 'https://avalokite.local/e2e-home' && bPrefs.data.do_not_track === true,
        `B prefs missing after transplant: ${JSON.stringify(bPrefs)}`
      );
      const bBm = await pumenCall(baseUrl, 'bookmark.list', { id: avB });
      assert(
        bBm.ok && bBm.data.some((b) => b.url === 'https://avalokite.local/slice-a'),
        `B bookmarks missing after transplant: ${JSON.stringify(bBm)}`
      );
      const aBmAfter = await pumenCall(baseUrl, 'bookmark.list', { id: avA });
      assert(
        aBmAfter.ok && aBmAfter.data.some((b) => b.url === 'https://avalokite.local/slice-a'),
        `source A bookmarks mutated: ${JSON.stringify(aBmAfter)}`
      );

      // 4) avatar.batch_clone (count=2) + avatar.batch_stop
      const clones = await pumenCall(baseUrl, 'avatar.batch_clone', {
        source_avatar_id: avA,
        count: 2,
        name_prefix: 'E2E-Clone',
        copy_data: true,
      });
      assert(
        clones.ok && Array.isArray(clones.data) && clones.data.length === 2,
        `avatar.batch_clone failed: ${JSON.stringify(clones)}`
      );
      assert(
        clones.data[0].id !== clones.data[1].id && clones.data[0].home.data_dir !== clones.data[1].home.data_dir,
        'batch_clone did not assign unique ids/dirs'
      );

      const bStop = await pumenCall(baseUrl, 'avatar.batch_stop', {
        avatar_ids: clones.data.map((c) => c.id),
      });
      assert(
        bStop.ok && bStop.data.succeeded === 2 && bStop.data.failed === 0,
        `avatar.batch_stop failed: ${JSON.stringify(bStop)}`
      );

      return `prefs=ok, deconstruct=${decon.data.engine_guess}, transplanted=${tr.data.copied_slices.join('+')}, batch_clones=2, batch_stop=2/2`;
    });

    await runCheck('14. Live Cache Storage + IndexedDB + HAR 1.2 + WaitFor + Scroll + EmulateMedia + PDF', async () => {
      // Ephemeral loopback server (127.0.0.1 is a Chromium Secure Context so CacheStorage & IndexedDB work natively)
      const srv = http.createServer((req, res) => {
        if (req.url === '/asset.json') {
          res.writeHead(200, { 'Content-Type': 'application/json' });
          res.end(JSON.stringify({ ok: true, source: 'check14' }));
          return;
        }
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
        res.end(`<!doctype html>
<html>
<head><title>AVK_CHECK14_PAGE</title></head>
<body style="margin:0;padding:16px;">
  <h1>Avalokite Check 14</h1>
  <div id="delayed">loading...</div>
  <div style="height:2600px;background:linear-gradient(#eef,#dde);">Tall Scrollable Area</div>
  <div id="footer-anchor">Footer Ready</div>
  <script>
    fetch('/asset.json').catch(() => {});
    setTimeout(() => {
      document.getElementById('delayed').textContent = 'AVK_READY_14';
    }, 250);
    try {
      const req = indexedDB.open('avk_e2e_idb', 1);
      req.onupgradeneeded = () => {
        const db = req.result;
        if (!db.objectStoreNames.contains('items')) {
          db.createObjectStore('items', { keyPath: 'id' });
        }
      };
      req.onsuccess = () => { try { req.result.close(); } catch (_) {} };
    } catch (_) {}
  </script>
</body>
</html>`);
      });
      await new Promise((resolve) => srv.listen(0, '127.0.0.1', resolve));
      const { port } = srv.address();
      const pageUrl = `http://127.0.0.1:${port}/check14`;

      try {
        const launched = await pumenCall(baseUrl, 'avatar.launch', { id: createdAvatarId });
        assert(launched.ok && launched.data.running && launched.data.cdp_port > 0, `launch failed: ${JSON.stringify(launched)}`);

        const nav = await pumenCall(baseUrl, 'tab.navigate', {
          id: createdAvatarId,
          url: pageUrl,
        });
        assert(nav.ok, `navigate failed: ${JSON.stringify(nav)}`);

        // 1) page.wait_for polls until delayed DOM text appears
        const waited = await pumenCall(baseUrl, 'page.wait_for', {
          avatar_id: createdAvatarId,
          selector: '#delayed',
          text: 'AVK_READY_14',
          url_contains: '/check14',
          timeout_ms: 6000,
        });
        assert(waited.ok && waited.data.matched === true, `page.wait_for failed: ${JSON.stringify(waited)}`);

        // 2) Live Cache Storage put -> list -> delete
        const cacheUrl = `http://127.0.0.1:${port}/avk-cached-entry`;
        const cPut = await pumenCall(baseUrl, 'storage.cache_put', {
          avatar_id: createdAvatarId,
          cache_name: 'avk-e2e-cache',
          url: cacheUrl,
          status: 200,
          content_type: 'application/json',
          body: '{"replaced":true,"tag":"avk14"}',
        });
        assert(cPut.ok && cPut.data.ok === true && cPut.data.verified === true, `storage.cache_put failed: ${JSON.stringify(cPut)}`);

        const cList = await pumenCall(baseUrl, 'storage.cache_list', {
          avatar_id: createdAvatarId,
        });
        assert(
          cList.ok && Array.isArray(cList.data) && cList.data.some((c) => c.cache_name === 'avk-e2e-cache' && c.entries.some((e) => e.url === cacheUrl)),
          `storage.cache_list missing custom entry: ${JSON.stringify(cList)}`
        );

        const cDel = await pumenCall(baseUrl, 'storage.cache_delete', {
          avatar_id: createdAvatarId,
          cache_name: 'avk-e2e-cache',
          url: cacheUrl,
        });
        assert(cDel.ok && cDel.data.deleted === true, `storage.cache_delete failed: ${JSON.stringify(cDel)}`);

        // 3) IndexedDB list
        const idb = await pumenCall(baseUrl, 'storage.indexeddb_list', {
          avatar_id: createdAvatarId,
        });
        assert(idb.ok && Array.isArray(idb.data), `storage.indexeddb_list failed: ${JSON.stringify(idb)}`);

        // 4) network.export_har (HAR 1.2 structure)
        const har = await pumenCall(baseUrl, 'network.export_har', {
          avatar_id: createdAvatarId,
        });
        assert(
          har.ok && har.data && har.data.log && har.data.log.version === '1.2' && Array.isArray(har.data.log.entries) && har.data.log.entries.length >= 1,
          `network.export_har invalid HAR 1.2: ${JSON.stringify(har)}`
        );

        // 5) page.scroll
        const sc = await pumenCall(baseUrl, 'page.scroll', {
          avatar_id: createdAvatarId,
          y: 650,
        });
        assert(sc.ok && sc.data.scrollY >= 500 && sc.data.scrollHeight >= 2000, `page.scroll failed: ${JSON.stringify(sc)}`);

        // 6) page.emulate_media (verified via live matchMedia)
        const em = await pumenCall(baseUrl, 'page.emulate_media', {
          avatar_id: createdAvatarId,
          media: 'print',
          color_scheme: 'dark',
          reduced_motion: 'reduce',
        });
        assert(em.ok, `page.emulate_media failed: ${JSON.stringify(em)}`);
        const mm = await pumenCall(baseUrl, 'debug.eval', {
          id: createdAvatarId,
          expression: '({ dark: window.matchMedia("(prefers-color-scheme: dark)").matches, print: window.matchMedia("print").matches })',
        });
        assert(
          mm.ok && mm.data.value && mm.data.value.dark === true && mm.data.value.print === true,
          `emulate_media matchMedia mismatch: ${JSON.stringify(mm)}`
        );

        // 7) page.pdf (verify decoded %PDF- header)
        const pdf = await pumenCall(baseUrl, 'page.pdf', {
          avatar_id: createdAvatarId,
          landscape: false,
          print_background: true,
        });
        assert(pdf.ok && typeof pdf.data.pdf_base64 === 'string' && pdf.data.byte_len > 100, `page.pdf failed: ${JSON.stringify(pdf)}`);
        const pdfBuf = Buffer.from(pdf.data.pdf_base64, 'base64');
        assert(pdfBuf.subarray(0, 5).toString('ascii') === '%PDF-', `PDF header mismatch: ${pdfBuf.subarray(0, 12).toString('ascii')}`);

        return `wait_for=${waited.data.elapsed_ms}ms, cache_put_list_del=ok, idb=${idb.data.length}, har_entries=${har.data.log.entries.length}, scrollY=${sc.data.scrollY}, media=dark+print, pdf_bytes=${pdfBuf.length}`;
      } finally {
        await pumenCall(baseUrl, 'avatar.stop', { id: createdAvatarId });
        await new Promise((resolve) => srv.close(resolve));
      }
    });

    await runCheck('15. Virtual /etc/hosts + Blocked Hosts + Debug Metrics + Extract Strings + Ephemeral Auto-Recycle', async () => {
      const mockSrv = http.createServer((req, res) => {
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
        res.end(`<!doctype html><html><head><title>AVK_VHOST_OK</title></head><body><div id="vhost">${req.headers.host || ''}</div></body></html>`);
      });
      await new Promise((resolve) => mockSrv.listen(0, '127.0.0.1', resolve));
      const { port: mockPort } = mockSrv.address();

      let ephId = null;
      try {
        const created = await pumenCall(baseUrl, 'preset.create', {
          name: 'E2E-Ephemeral-VHost',
          preset: 'headless',
        });
        assert(created.ok && created.data.id, `create ephemeral failed: ${JSON.stringify(created)}`);
        const prof = created.data;
        ephId = prof.id;
        const ephDataDir = prof.home.data_dir;
        prof.home.ephemeral = true;
        const saved = await pumenCall(baseUrl, 'avatar.upsert', { profile: prof });
        assert(saved.ok && saved.data.home.ephemeral === true, `upsert ephemeral failed: ${JSON.stringify(saved)}`);

        // Configure per-avatar virtual /etc/hosts and blocked hosts BEFORE launch
        // (profile.needs_local_proxy() must auto-start local micro-proxy!)
        const setHost = await pumenCall(baseUrl, 'proxy.set_host_overrides', {
          avatar_id: ephId,
          host_overrides: { 'virtual.avk.local': `127.0.0.1:${mockPort}` },
        });
        assert(setHost.ok && setHost.data.count === 1, `proxy.set_host_overrides failed: ${JSON.stringify(setHost)}`);

        const setBlock = await pumenCall(baseUrl, 'proxy.set_blocked_hosts', {
          avatar_id: ephId,
          blocked_hosts: ['*.blocked.avk.invalid'],
        });
        assert(setBlock.ok && setBlock.data.count === 1, `proxy.set_blocked_hosts failed: ${JSON.stringify(setBlock)}`);

        // Launch avatar -> local proxy should auto-spin via profile.needs_local_proxy()
        const launched = await pumenCall(baseUrl, 'avatar.launch', { id: ephId });
        assert(
          launched.ok && launched.data.running && launched.data.local_proxy_port > 0,
          `ephemeral launch failed or proxy not started: ${JSON.stringify(launched)}`
        );
        assert(fs.existsSync(ephDataDir), `expected ephemeral data_dir to exist while running: ${ephDataDir}`);

        // 1) Navigate to virtual host -> routed to mockSrv with original Host header
        const nav1 = await pumenCall(baseUrl, 'tab.navigate', {
          id: ephId,
          url: 'http://virtual.avk.local/hello',
        });
        assert(nav1.ok, `virtual host navigate failed: ${JSON.stringify(nav1)}`);
        const w1 = await pumenCall(baseUrl, 'page.wait_for', {
          avatar_id: ephId,
          selector: '#vhost',
          text: 'virtual.avk.local',
          timeout_ms: 6000,
        });
        assert(w1.ok && w1.data.title === 'AVK_VHOST_OK', `virtual host page mismatch: ${JSON.stringify(w1)}`);

        // 2) Navigate to blocked host -> micro-proxy returns 403 BLOCKED
        await pumenCall(baseUrl, 'tab.navigate', {
          id: ephId,
          url: 'http://ads.blocked.avk.invalid/track',
        });
        await new Promise((r) => setTimeout(r, 500));
        const traffic = await pumenCall(baseUrl, 'proxy.traffic', { id: ephId, limit: 20 });
        assert(
          traffic.ok && traffic.data.some((t) => String(t.target).includes('ads.blocked.avk.invalid') && t.status === '403 BLOCKED'),
          `expected 403 BLOCKED traffic entry: ${JSON.stringify(traffic)}`
        );
        const cleared = await pumenCall(baseUrl, 'proxy.traffic_clear', { avatar_id: ephId });
        assert(cleared.ok && cleared.data.cleared === true, `proxy.traffic_clear failed: ${JSON.stringify(cleared)}`);

        // 3) debug.metrics (real working set MB & thread count)
        const metrics = await pumenCall(baseUrl, 'debug.metrics', { avatar_id: ephId });
        assert(
          metrics.ok && metrics.data.root_pid > 0 && metrics.data.process_count >= 1 && metrics.data.total_threads >= 1 && metrics.data.total_working_set_mb > 0,
          `debug.metrics invalid: ${JSON.stringify(metrics)}`
        );

        // 4) debug.extract_strings (guarded browser process heap string extraction)
        const strs = await pumenCall(baseUrl, 'debug.extract_strings', {
          avatar_id: ephId,
          min_len: 8,
          max_results: 30,
        });
        assert(
          strs.ok && Array.isArray(strs.data) && strs.data.length >= 1 && strs.data[0].text && strs.data[0].address,
          `debug.extract_strings returned no strings: ${JSON.stringify(strs)}`
        );

        // 5) Ephemeral stop -> data_dir moved cleanly to Windows Recycle Bin
        const stopRes = await pumenCall(baseUrl, 'avatar.stop', { id: ephId });
        assert(
          stopRes.ok && stopRes.data.ephemeral_recycled === true,
          `ephemeral stop did not recycle data_dir: ${JSON.stringify(stopRes)}`
        );
        assert(!fs.existsSync(ephDataDir), `ephemeral data_dir still exists after stop: ${ephDataDir}`);

        return `vhost=virtual.avk.local->127.0.0.1:${mockPort}, blocked=403, metrics=${metrics.data.process_count}p/${metrics.data.total_threads}t/${metrics.data.total_working_set_mb.toFixed(1)}MB, strings=${strs.data.length}, ephemeral_recycled=true`;
      } finally {
        if (ephId) {
          try { await pumenCall(baseUrl, 'avatar.stop', { id: ephId }); } catch (_) {}
        }
        await new Promise((resolve) => mockSrv.close(resolve));
      }
    });

    await runCheck('16. CRX3 Extension Archive Install + Granular Clear Browsing Data + One-Shot Dispatch URL Preservation', async () => {
      const srv16 = http.createServer((req, res) => {
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
        if (req.url && req.url.startsWith('/dispatched-once')) {
          res.end('<!doctype html><html><head><title>AVK_DISPATCHED_16</title></head><body><div id="dispatch-marker">AVK_DISPATCHED_16</div></body></html>');
          return;
        }
        res.end('<!doctype html><html><head><title>AVK_SAVED_STARTUP_16</title></head><body><div id="saved-marker">SAVED</div></body></html>');
      });
      await new Promise((resolve) => srv16.listen(0, '127.0.0.1', resolve));
      const { port: port16 } = srv16.address();
      const savedStartupUrl = `http://127.0.0.1:${port16}/saved-startup`;
      const dispatchedUrl = `http://127.0.0.1:${port16}/dispatched-once`;

      let check16Id = null;
      let extAvatarId = null;
      try {
        // 1) Create a Bare Chromium avatar, synthesize a real CRX3 archive, and install via `extension.install_archive`
        const extAv = await pumenCall(baseUrl, 'preset.create', {
          name: 'E2E-Check16-CRX3',
          preset: 'bare_chromium',
        });
        assert(extAv.ok && extAv.data.id, `create ext avatar failed: ${JSON.stringify(extAv)}`);
        extAvatarId = extAv.data.id;

        const crxPath = path.join(tmpRoot, 'avk-e2e-crx3.crx');
        const zipPayload = buildStoreZip([
          {
            name: 'manifest.json',
            content: JSON.stringify({
              manifest_version: 3,
              name: 'Avalokite E2E CRX3 Extension',
              version: '1.2.3',
              description: 'Real synthetic CRX3 archive installed via Pumen',
              permissions: ['storage'],
            }),
          },
          {
            name: 'background.js',
            content: 'console.log("avk-e2e-crx3-ready");\n',
          },
        ]);
        fs.writeFileSync(crxPath, wrapAsCrx3(zipPayload));

        const extInst = await pumenCall(baseUrl, 'extension.install_archive', {
          avatar_id: extAvatarId,
          archive_path: crxPath,
        });
        assert(
          extInst.ok &&
            extInst.data &&
            extInst.data.extension &&
            extInst.data.extension.valid === true &&
            extInst.data.extension.name === 'Avalokite E2E CRX3 Extension' &&
            extInst.data.extension.version === '1.2.3',
          `extension.install_archive failed: ${JSON.stringify(extInst)}`
        );
        const extractedDir = extInst.data.extension.dir;
        assert(
          fs.existsSync(path.join(extractedDir, 'manifest.json')),
          `extracted manifest.json missing at ${extractedDir}`
        );
        assert(
          Array.isArray(extInst.data.extension_dirs) && extInst.data.extension_dirs.includes(extractedDir),
          `extension_dirs missing extracted dir: ${JSON.stringify(extInst.data.extension_dirs)}`
        );

        const afterExtProf = await pumenCall(baseUrl, 'avatar.get', { id: extAvatarId });
        assert(
          afterExtProf.ok && afterExtProf.data.extensions.extension_dirs.includes(extractedDir),
          `persisted profile.extensions.extension_dirs missing ${extractedDir}`
        );
        const extList = await pumenCall(baseUrl, 'extension.list', { id: extAvatarId });
        assert(
          extList.ok && extList.data.some((e) => e.valid && e.name === 'Avalokite E2E CRX3 Extension' && e.version === '1.2.3'),
          `extension.list missing installed CRX3 extension: ${JSON.stringify(extList)}`
        );

        // 2) Create a headless avatar with saved startup_urls, then dispatch a one-shot URL while STOPPED
        const created = await pumenCall(baseUrl, 'preset.create', {
          name: 'E2E-Check16-Clear-Dispatch',
          preset: 'headless',
        });
        assert(created.ok && created.data.id, `create check16 avatar failed: ${JSON.stringify(created)}`);
        const prof = created.data;
        check16Id = prof.id;
        prof.kernel.startup_urls = [savedStartupUrl];
        const savedProf = await pumenCall(baseUrl, 'avatar.upsert', { profile: prof });
        assert(
          savedProf.ok && Array.isArray(savedProf.data.kernel.startup_urls) && savedProf.data.kernel.startup_urls[0] === savedStartupUrl,
          `failed to persist initial startup_urls: ${JSON.stringify(savedProf)}`
        );

        const disp = await pumenCall(baseUrl, 'route.dispatch', {
          url: dispatchedUrl,
          avatar_id: check16Id,
        });
        assert(
          disp.ok && disp.data.action === 'launched_and_opened' && disp.data.state && disp.data.state.running === true,
          `route.dispatch on stopped avatar failed: ${JSON.stringify(disp)}`
        );

        const waited = await pumenCall(baseUrl, 'page.wait_for', {
          avatar_id: check16Id,
          selector: '#dispatch-marker',
          text: 'AVK_DISPATCHED_16',
          url_contains: '/dispatched-once',
          timeout_ms: 8000,
        });
        assert(waited.ok && waited.data.matched === true, `dispatched page did not load: ${JSON.stringify(waited)}`);

        const profAfterDispatch = await pumenCall(baseUrl, 'avatar.get', { id: check16Id });
        assert(
          profAfterDispatch.ok &&
            Array.isArray(profAfterDispatch.data.kernel.startup_urls) &&
            profAfterDispatch.data.kernel.startup_urls.length === 1 &&
            profAfterDispatch.data.kernel.startup_urls[0] === savedStartupUrl,
          `dispatch_url mutated saved startup_urls in SQLite! got: ${JSON.stringify(profAfterDispatch.data.kernel.startup_urls)}`
        );

        // 3) Inject cookie + localStorage item, then call `storage.clear_browsing_data` and verify both are cleared
        const setCookie = await pumenCall(baseUrl, 'cookie.set', {
          id: check16Id,
          cookie: {
            name: 'avk_clear_cookie',
            value: 'tok_clear_16',
            url: `http://127.0.0.1:${port16}/`,
          },
        });
        assert(setCookie.ok && setCookie.data.injected === 1, `cookie.set failed: ${JSON.stringify(setCookie)}`);

        const setLs = await pumenCall(baseUrl, 'storage.set', {
          id: check16Id,
          kind: 'local',
          key: 'avk_clear_ls',
          value: 'val_clear_16',
        });
        assert(setLs.ok, `storage.set failed: ${JSON.stringify(setLs)}`);

        const beforeCookies = await pumenCall(baseUrl, 'cookie.list', { id: check16Id });
        assert(
          beforeCookies.ok && beforeCookies.data.some((c) => c.name === 'avk_clear_cookie'),
          'injected cookie not visible before clear'
        );
        const beforeStorage = await pumenCall(baseUrl, 'storage.get', { id: check16Id });
        assert(
          beforeStorage.ok && beforeStorage.data.local_storage.avk_clear_ls === 'val_clear_16',
          `injected localStorage not visible before clear: ${JSON.stringify(beforeStorage)}`
        );

        const clearRes = await pumenCall(baseUrl, 'storage.clear_browsing_data', {
          avatar_id: check16Id,
          clear_cookies: true,
          clear_cache: true,
          clear_storage: true,
        });
        assert(
          clearRes.ok &&
            clearRes.data.cookies_cleared === true &&
            clearRes.data.cache_cleared === true &&
            clearRes.data.storage_cleared === true,
          `storage.clear_browsing_data failed: ${JSON.stringify(clearRes)}`
        );

        const afterCookies = await pumenCall(baseUrl, 'cookie.list', { id: check16Id });
        assert(
          afterCookies.ok && !afterCookies.data.some((c) => c.name === 'avk_clear_cookie'),
          `cookie was NOT cleared: ${JSON.stringify(afterCookies)}`
        );
        const afterStorage = await pumenCall(baseUrl, 'storage.get', { id: check16Id });
        assert(
          afterStorage.ok && !('avk_clear_ls' in (afterStorage.data.local_storage || {})),
          `localStorage was NOT cleared: ${JSON.stringify(afterStorage)}`
        );

        return `crx3=${extInst.data.extension.name}@${extInst.data.extension.version}, clear_browsing_data=cookies+cache+storage, startup_urls_preserved=true`;
      } finally {
        if (check16Id) {
          try { await pumenCall(baseUrl, 'avatar.stop', { id: check16Id }); } catch (_) {}
        }
        await new Promise((resolve) => srv16.close(resolve));
      }
    });

    await runCheck('17. Real HTTPS Rewrite Rule (CDP Fetch + Micro-Proxy Simultaneous + Hot-Reload) & avatar_id/id Unification', async () => {
      const tlsCreds = generateSelfSignedLoopbackCert();
      const httpsSrv = https.createServer(tlsCreds, (req, res) => {
        res.writeHead(200, {
          'Content-Type': 'text/html; charset=utf-8',
          'Cache-Control': 'no-store',
        });
        res.end(`<!doctype html><html><head><title>AVK_HTTPS_17</title></head><body><div id="payload">ORIGINAL_HTTPS_BODY</div><span id="path">${req.url || '/'}</span></body></html>`);
      });
      await new Promise((resolve) => httpsSrv.listen(0, '127.0.0.1', resolve));
      const { port: tlsPort } = httpsSrv.address();

      let httpsAvatarId = null;
      try {
        const created = await pumenCall(baseUrl, 'preset.create', {
          name: 'E2E-Check17-HTTPS-Rewrite',
          preset: 'headless',
        });
        assert(created.ok && created.data.id, `create check17 avatar failed: ${JSON.stringify(created)}`);
        const prof = created.data;
        httpsAvatarId = prof.id;
        prof.kernel.extra_args = [...(prof.kernel.extra_args || []), '--ignore-certificate-errors'];
        prof.network.use_local_proxy = true;
        prof.network.rewrite_rules = [
          {
            id: 'https-rw-v1',
            name: 'HTTPS Body Rewrite V1',
            enabled: true,
            url_pattern: 'https://127.0.0.1*',
            set_request_headers: {},
            remove_request_headers: [],
            set_response_headers: { 'X-Avalokite-Https': 'v1' },
            body_find: 'ORIGINAL_HTTPS_BODY',
            body_replace: 'REWRITTEN_HTTPS_V1',
            disable_cache: true,
          },
        ];
        const saved = await pumenCall(baseUrl, 'avatar.upsert', { profile: prof });
        assert(saved.ok, `upsert check17 failed: ${JSON.stringify(saved)}`);

        // Verify Gap #3: avatar.get / avatar.launch / tab.navigate / debug.eval / proxy.rules_set ALL work with `avatar_id`!
        const gotByAlias = await pumenCall(baseUrl, 'avatar.get', { avatar_id: httpsAvatarId });
        assert(gotByAlias.ok && gotByAlias.data.id === httpsAvatarId, `avatar.get(avatar_id) failed: ${JSON.stringify(gotByAlias)}`);

        const launched = await pumenCall(baseUrl, 'avatar.launch', { avatar_id: httpsAvatarId });
        assert(
          launched.ok && launched.data.running && launched.data.cdp_port > 0 && launched.data.local_proxy_port > 0,
          `check17 launch failed or missing simultaneous CDP+proxy: ${JSON.stringify(launched)}`
        );

        // 1) Navigate to real HTTPS endpoint -> assert rewritten body V1
        const nav1 = await pumenCall(baseUrl, 'tab.navigate', {
          avatar_id: httpsAvatarId,
          url: `https://127.0.0.1:${tlsPort}/secret`,
        });
        assert(nav1.ok, `https navigate 1 failed: ${JSON.stringify(nav1)}`);

        const wait1 = await pumenCall(baseUrl, 'page.wait_for', {
          avatar_id: httpsAvatarId,
          selector: '#payload',
          text: 'REWRITTEN_HTTPS_V1',
          url_contains: '/secret',
          timeout_ms: 8000,
        });
        assert(wait1.ok && wait1.data.matched === true, `HTTPS V1 rewrite did not match: ${JSON.stringify(wait1)}`);

        const body1 = await pumenCall(baseUrl, 'debug.eval', {
          avatar_id: httpsAvatarId,
          expression: 'document.body.innerText',
        });
        assert(
          body1.ok && String(body1.data.value).includes('REWRITTEN_HTTPS_V1') && !String(body1.data.value).includes('ORIGINAL_HTTPS_BODY'),
          `HTTPS V1 body mismatch: ${JSON.stringify(body1)}`
        );

        // 2) Live hot-reload rules via `proxy.rules_set` WITHOUT restarting browser -> assert rewritten body V2!
        const hotUpdate = await pumenCall(baseUrl, 'proxy.rules_set', {
          avatar_id: httpsAvatarId,
          rules: [
            {
              id: 'https-rw-v2',
              name: 'HTTPS Body Rewrite Hot V2',
              enabled: true,
              url_pattern: 'https://127.0.0.1*',
              set_request_headers: {},
              remove_request_headers: [],
              set_response_headers: { 'X-Avalokite-Https': 'v2' },
              body_find: 'ORIGINAL_HTTPS_BODY',
              body_replace: 'REWRITTEN_HTTPS_HOT_V2',
              disable_cache: true,
            },
          ],
        });
        assert(hotUpdate.ok, `proxy.rules_set hot reload failed: ${JSON.stringify(hotUpdate)}`);

        const nav2 = await pumenCall(baseUrl, 'tab.navigate', {
          avatar_id: httpsAvatarId,
          url: `https://127.0.0.1:${tlsPort}/secret2`,
        });
        assert(nav2.ok, `https navigate 2 failed: ${JSON.stringify(nav2)}`);

        const wait2 = await pumenCall(baseUrl, 'page.wait_for', {
          avatar_id: httpsAvatarId,
          selector: '#payload',
          text: 'REWRITTEN_HTTPS_HOT_V2',
          url_contains: '/secret2',
          timeout_ms: 8000,
        });
        assert(wait2.ok && wait2.data.matched === true, `HTTPS hot-reload V2 did not match: ${JSON.stringify(wait2)}`);

        const body2 = await pumenCall(baseUrl, 'debug.eval', {
          avatar_id: httpsAvatarId,
          expression: 'document.body.innerText',
        });
        assert(
          body2.ok && String(body2.data.value).includes('REWRITTEN_HTTPS_HOT_V2'),
          `HTTPS V2 body mismatch: ${JSON.stringify(body2)}`
        );

        return `https_port=${tlsPort}, cdp=${launched.data.cdp_port}+proxy=${launched.data.local_proxy_port}, v1=REWRITTEN_HTTPS_V1, hot_v2=REWRITTEN_HTTPS_HOT_V2, avatar_id_alias=ok`;
      } finally {
        if (httpsAvatarId) {
          try { await pumenCall(baseUrl, 'avatar.stop', { avatar_id: httpsAvatarId }); } catch (_) {}
        }
        await new Promise((resolve) => httpsSrv.close(resolve));
      }
    });

    await runCheck('18. Universal Browser Prober + Custom Recipe CRUD + Real Live Probe + Persistent SQLite pending_links', async () => {
      // 1) Synthetic portable folders for static prober
      const probeSamplesDir = path.join(tmpRoot, 'probe-samples');
      const dir360 = path.join(probeSamplesDir, '360se-portable');
      const dirElectron = path.join(probeSamplesDir, 'electron-portable');
      const dirCustom = path.join(probeSamplesDir, 'custom-portable');
      fs.mkdirSync(dir360, { recursive: true });
      fs.mkdirSync(path.join(dirElectron, 'resources'), { recursive: true });
      fs.mkdirSync(dirCustom, { recursive: true });

      fs.writeFileSync(path.join(dir360, '360se.exe'), 'stub');
      fs.writeFileSync(path.join(dir360, 'icudtl.dat'), 'icu');
      fs.writeFileSync(path.join(dir360, 'se_core.dll'), 'dual');

      fs.writeFileSync(path.join(dirElectron, 'MyElectronApp.exe'), 'stub');
      fs.writeFileSync(path.join(dirElectron, 'resources', 'app.asar'), 'asar');

      fs.writeFileSync(path.join(dirCustom, 'CustomPortable.exe'), 'stub');
      fs.writeFileSync(path.join(dirCustom, 'icudtl.dat'), 'icu');
      fs.writeFileSync(path.join(dirCustom, 'v8_context_snapshot.bin'), 'v8');

      const p360 = await pumenCall(baseUrl, 'takeover.probe_binary', { path: dir360 });
      assert(
        p360.ok && p360.data.engine_family === 'dualcore_chromium' && p360.data.matched_recipe_id === '360-se',
        `360se probe mismatch: ${JSON.stringify(p360)}`
      );

      const pElec = await pumenCall(baseUrl, 'takeover.probe_binary', { path: dirElectron });
      assert(
        pElec.ok && pElec.data.engine_family === 'electron_cef' && pElec.data.synthesized_recipe.kernel_kind === 'electron',
        `electron probe mismatch: ${JSON.stringify(pElec)}`
      );

      const pCust = await pumenCall(baseUrl, 'takeover.probe_binary', { path: dirCustom });
      assert(
        pCust.ok && pCust.data.engine_family === 'chromium' && pCust.data.matched_recipe_id === null && pCust.data.supports_cdp_likely === true,
        `custom portable probe mismatch: ${JSON.stringify(pCust)}`
      );

      // 2) Mobile UA presets + Custom Recipe CRUD (17 built-ins + 1 custom -> delete -> 17)
      const mobileUas = await pumenCall(baseUrl, 'recipe.mobile_ua_presets');
      assert(mobileUas.ok && Array.isArray(mobileUas.data) && mobileUas.data.length >= 4, `mobile_ua_presets failed: ${JSON.stringify(mobileUas)}`);

      const baseRecipes = await pumenCall(baseUrl, 'recipe.list');
      assert(baseRecipes.ok && baseRecipes.data.length === 17, `expected 17 built-in recipes, got ${baseRecipes.data?.length}`);

      const customRec = { ...pCust.data.synthesized_recipe, id: 'custom:e2e-portable', name: 'E2E Custom Portable' };
      const upRec = await pumenCall(baseUrl, 'recipe.upsert', { recipe: customRec });
      assert(upRec.ok && upRec.data.id === 'custom:e2e-portable' && upRec.data.is_custom === true, `recipe.upsert failed: ${JSON.stringify(upRec)}`);

      const afterUpRecipes = await pumenCall(baseUrl, 'recipe.list');
      assert(
        afterUpRecipes.ok && afterUpRecipes.data.length === 18 && afterUpRecipes.data.some((r) => r.id === 'custom:e2e-portable' && r.is_custom === true),
        `recipe.list missing custom recipe: count=${afterUpRecipes.data?.length}`
      );

      const delRec = await pumenCall(baseUrl, 'recipe.delete', { id: 'custom:e2e-portable' });
      assert(delRec.ok, `recipe.delete failed: ${JSON.stringify(delRec)}`);

      const afterDelRecipes = await pumenCall(baseUrl, 'recipe.list');
      assert(
        afterDelRecipes.ok && afterDelRecipes.data.length === 17 && !afterDelRecipes.data.some((r) => r.id === 'custom:e2e-portable'),
        `custom recipe not deleted: count=${afterDelRecipes.data?.length}`
      );

      // 3) Real Live Probe on Playwright Chromium
      const kernels = await pumenCall(baseUrl, 'kernel.list');
      assert(kernels.ok && Array.isArray(kernels.data), 'kernel.list failed');
      const pwChromium =
        kernels.data.find((k) => k.source === 'playwright' && k.kind === 'chromium' && fs.existsSync(k.executable_path)) ||
        kernels.data.find((k) => (k.kind === 'chromium' || k.kind === 'external_chromium') && fs.existsSync(k.executable_path));
      assert(pwChromium, 'no real Chromium executable found for takeover.live_probe');

      const liveChr = await pumenCall(baseUrl, 'takeover.live_probe', {
        executable_path: pwChromium.executable_path,
        isolate_env_dirs: true,
      });
      assert(
        liveChr.ok && liveChr.data.launched === true && liveChr.data.cdp_available === true && liveChr.data.ua_override_ok === true,
        `live_probe Chromium failed: ${JSON.stringify(liveChr)}`
      );

      // 4) Persistent SQLite pending_links across daemon restart
      const persistDir = path.join(tmpRoot, 'pending-persist');
      fs.mkdirSync(persistDir, { recursive: true });
      const portA = await getFreePort();
      const portB = await getFreePort();
      const urlA = `http://127.0.0.1:${portA}`;
      const urlB = `http://127.0.0.1:${portB}`;
      let daemonA = null;
      let daemonB = null;
      try {
        daemonA = spawn(avkExe, ['--data-dir', persistDir, 'daemon', '--port', String(portA), '--tier', 'full_admin'], {
          cwd: ROOT,
          env: { ...process.env, AVALOKITE_DATA_DIR: persistDir, AVK_NO_GUI_SPAWN: '1' },
          stdio: ['ignore', 'pipe', 'pipe'],
        });
        await waitForHealth(urlA);

        const rAsk = await pumenCall(urlA, 'route.upsert', {
          name: 'Persist Pending Rule',
          scheme: 'https',
          host_pattern: 'example.org',
          path_pattern: '*',
          action: 'ask',
          enabled: true,
          priority: 1,
        });
        assert(rAsk.ok, `persist route.upsert failed: ${JSON.stringify(rAsk)}`);

        const enq = await pumenCall(urlA, 'route.dispatch', {
          url: 'https://example.org/s/persist-restart-18',
        });
        assert(enq.ok && enq.data.action === 'ask_chooser' && enq.data.pending_id, `persist dispatch failed: ${JSON.stringify(enq)}`);
        const persistedId = enq.data.pending_id;

        // Kill daemon A and wait briefly for SQLite lock release
        daemonA.kill();
        await new Promise((r) => setTimeout(r, 350));
        daemonA = null;

        // Start daemon B against the exact same data_dir
        daemonB = spawn(avkExe, ['--data-dir', persistDir, 'daemon', '--port', String(portB), '--tier', 'full_admin'], {
          cwd: ROOT,
          env: { ...process.env, AVALOKITE_DATA_DIR: persistDir, AVK_NO_GUI_SPAWN: '1' },
          stdio: ['ignore', 'pipe', 'pipe'],
        });
        await waitForHealth(urlB);

        const afterRestart = await pumenCall(urlB, 'route.pending_list');
        assert(
          afterRestart.ok &&
            Array.isArray(afterRestart.data) &&
            afterRestart.data.some((p) => p.id === persistedId && p.url === 'https://example.org/s/persist-restart-18'),
          `pending_links did not survive daemon restart: ${JSON.stringify(afterRestart)}`
        );
      } finally {
        if (daemonA) daemonA.kill();
        if (daemonB) daemonB.kill();
      }

      return `probes=dualcore+electron+chromium, recipes=17+1->17, mobile_uas=${mobileUas.data.length}, live_chr=${liveChr.data.cdp_browser}(${liveChr.data.duration_ms}ms), sqlite_pending_persist=ok`;
    });

    await runCheck('19. Single-Port Loopback CDP Gateway (URL Rewrite + CSWSH 403 + Live WS Runtime.evaluate)', async () => {
      let gwAvatarId = null;
      try {
        const created = await pumenCall(baseUrl, 'preset.create', {
          name: 'E2E-Check19-Gateway',
          preset: 'headless',
        });
        assert(created.ok && created.data.id, `create check19 avatar failed: ${JSON.stringify(created)}`);
        gwAvatarId = created.data.id;

        const launched = await pumenCall(baseUrl, 'avatar.launch', { avatar_id: gwAvatarId });
        assert(launched.ok && launched.data.running && launched.data.cdp_port > 0, `launch check19 failed: ${JSON.stringify(launched)}`);

        // 1) Query gateway.endpoints via Pumen
        const epRes = await pumenCall(baseUrl, 'gateway.endpoints', { avatar_id: gwAvatarId });
        assert(epRes.ok && epRes.data, `gateway.endpoints failed: ${JSON.stringify(epRes)}`);

        // 2) GET /cdp/<id>/json/version -> verifies rewritten webSocketDebuggerUrl
        const verResp = await fetch(`${baseUrl}/cdp/${encodeURIComponent(gwAvatarId)}/json/version`);
        assert(verResp.status === 200, `gateway /json/version HTTP ${verResp.status}`);
        const verJson = await verResp.json();
        const expectedPrefix = `ws://127.0.0.1:${daemonPort}/cdp/${gwAvatarId}/`;
        assert(
          typeof verJson.webSocketDebuggerUrl === 'string' && verJson.webSocketDebuggerUrl.startsWith(expectedPrefix),
          `webSocketDebuggerUrl not rewritten to single-port gateway: ${JSON.stringify(verJson)}`
        );

        // 3) GET /cdp/<id>/json/list -> locate rewritten page target WS URL
        const listResp = await fetch(`${baseUrl}/cdp/${encodeURIComponent(gwAvatarId)}/json/list`);
        assert(listResp.status === 200, `gateway /json/list HTTP ${listResp.status}`);
        const targets = await listResp.json();
        const pageTarget = Array.isArray(targets)
          ? targets.find((t) => t && t.type === 'page' && typeof t.webSocketDebuggerUrl === 'string')
          : null;
        assert(
          pageTarget && pageTarget.webSocketDebuggerUrl.startsWith(expectedPrefix),
          `page target WS URL not rewritten: ${JSON.stringify(targets)}`
        );
        const pageWsPath = new URL(pageTarget.webSocketDebuggerUrl).pathname;

        // 4) CSWSH defense: cross-origin Origin: http://evil.example MUST be rejected with 403
        const evilProbe = await rawWsUpgradeProbe(daemonPort, pageWsPath, {
          Origin: 'http://evil.example',
        });
        evilProbe.sock.destroy();
        assert(
          evilProbe.status === 403,
          `expected 403 CSWSH rejection for evil Origin, got ${evilProbe.status}: ${evilProbe.head}`
        );

        // 5) Valid loopback WS client connects through gateway and executes Runtime.evaluate
        const evalReply = await wsCdpEvaluate(daemonPort, pageWsPath, '21 * 2');
        const evalVal = evalReply?.result?.result?.value;
        assert(evalVal === 42, `WS gateway Runtime.evaluate mismatch: ${JSON.stringify(evalReply)}`);

        return `gateway_ws=${pageWsPath}, cswsh_origin=403, ws_eval=42`;
      } finally {
        if (gwAvatarId) {
          try { await pumenCall(baseUrl, 'avatar.stop', { avatar_id: gwAvatarId }); } catch (_) {}
        }
      }
    });

    await runCheck('20. Clean-Room page.markdown + page.structured_data + Smart page.wait_for (settled + wait_script)', async () => {
      const srv20 = http.createServer((req, res) => {
        if (req.url === '/article.md') {
          res.writeHead(200, { 'Content-Type': 'text/markdown; charset=utf-8' });
          res.end('# Alternate Markdown');
          return;
        }
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
        res.end(`<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>AVK Check 20 Article</title>
  <meta name="description" content="Clean-room extraction verification description" />
  <meta property="og:title" content="Avalokite OG Heading" />
  <meta property="og:type" content="article" />
  <link rel="alternate" type="text/markdown" href="/article.md" />
  <script type="application/ld+json">{"@context":"https://schema.org","@type":"Article","headline":"Avalokite Cleanroom JSON-LD"}</script>
</head>
<body>
  <nav class="site-nav"><a href="/home">NAV_CLUTTER_TOKEN_20</a></nav>
  <main>
    <article>
      <h1>Avalokite Markdown Heading</h1>
      <p>This clean-room article body contains rich semantic prose so clutter stripping preserves main content accurately without discarding meaningful text.</p>
      <pre><code class="language-rust">fn avalokite_check20() -> u32 { 2026 }</code></pre>
    </article>
  </main>
  <footer class="site-footer">FOOTER_CLUTTER_TOKEN_20</footer>
  <script>
    setTimeout(() => { window.__avkCheck20Ready = true; }, 180);
  </script>
</body>
</html>`);
      });
      await new Promise((resolve) => srv20.listen(0, '127.0.0.1', resolve));
      const { port: port20 } = srv20.address();

      let av20Id = null;
      try {
        const created = await pumenCall(baseUrl, 'preset.create', {
          name: 'E2E-Check20-Extract',
          preset: 'headless',
        });
        assert(created.ok && created.data.id, `create check20 avatar failed: ${JSON.stringify(created)}`);
        av20Id = created.data.id;

        const launched = await pumenCall(baseUrl, 'avatar.launch', { avatar_id: av20Id });
        assert(launched.ok && launched.data.running, `launch check20 failed: ${JSON.stringify(launched)}`);

        const nav = await pumenCall(baseUrl, 'tab.navigate', {
          avatar_id: av20Id,
          url: `http://127.0.0.1:${port20}/doc`,
        });
        assert(nav.ok, `navigate check20 failed: ${JSON.stringify(nav)}`);

        // 1) Smart wait_for with wait_until="settled" + wait_script
        const waited = await pumenCall(baseUrl, 'page.wait_for', {
          avatar_id: av20Id,
          wait_until: 'settled',
          wait_script: 'window.__avkCheck20Ready === true',
          timeout_ms: 8000,
        });
        assert(waited.ok && waited.data.matched === true, `smart wait_for failed: ${JSON.stringify(waited)}`);

        // 2) Clean-room page.markdown (clutter stripped, heading & code preserved, alternate markdown detected)
        const md = await pumenCall(baseUrl, 'page.markdown', {
          avatar_id: av20Id,
          strip_mode: 'clutter',
        });
        assert(md.ok && md.data && typeof md.data.markdown === 'string', `page.markdown failed: ${JSON.stringify(md)}`);
        assert(md.data.markdown.includes('Avalokite Markdown Heading'), `markdown missing H1: ${md.data.markdown}`);
        assert(md.data.markdown.includes('fn avalokite_check20() -> u32 { 2026 }'), `markdown missing code block: ${md.data.markdown}`);
        assert(!md.data.markdown.includes('NAV_CLUTTER_TOKEN_20'), `nav clutter not stripped: ${md.data.markdown}`);
        assert(!md.data.markdown.includes('FOOTER_CLUTTER_TOKEN_20'), `footer clutter not stripped: ${md.data.markdown}`);
        assert(
          typeof md.data.alternate_markdown_url === 'string' && md.data.alternate_markdown_url.endsWith('/article.md'),
          `alternate markdown link missing: ${JSON.stringify(md.data)}`
        );

        // 3) Single-pass page.structured_data (JSON-LD + OpenGraph + Meta)
        const sd = await pumenCall(baseUrl, 'page.structured_data', { avatar_id: av20Id });
        assert(sd.ok && sd.data, `page.structured_data failed: ${JSON.stringify(sd)}`);
        assert(
          Array.isArray(sd.data.json_ld) && sd.data.json_ld.some((j) => j.headline === 'Avalokite Cleanroom JSON-LD'),
          `structured_data missing JSON-LD: ${JSON.stringify(sd.data)}`
        );
        const ogTitle = sd.data.open_graph?.title || sd.data.open_graph?.['og:title'];
        assert(ogTitle === 'Avalokite OG Heading', `structured_data OG title mismatch: ${JSON.stringify(sd.data.open_graph)}`);
        assert(
          sd.data.meta?.description === 'Clean-room extraction verification description',
          `structured_data meta mismatch: ${JSON.stringify(sd.data.meta)}`
        );

        return `wait_settled=ok, md_bytes=${md.data.byte_len}, alt_md=/article.md, json_ld=${sd.data.json_ld.length}, og=ok`;
      } finally {
        if (av20Id) {
          try { await pumenCall(baseUrl, 'avatar.stop', { avatar_id: av20Id }); } catch (_) {}
        }
        await new Promise((resolve) => srv20.close(resolve));
      }
    });

    await runCheck('21. Resource-Type Blocking (image onerror) + Post-DNS SSRF Guard (403 -> Disable -> 200)', async () => {
      const pngBytes = makeSolidPng(8, 8, 90, 112, 82);
      const srv21 = http.createServer((req, res) => {
        if (req.url && req.url.startsWith('/pixel.png')) {
          res.writeHead(200, { 'Content-Type': 'image/png', 'Cache-Control': 'no-store' });
          res.end(pngBytes);
          return;
        }
        if (req.url && req.url.startsWith('/ssrf-ping')) {
          res.writeHead(200, { 'Content-Type': 'text/plain; charset=utf-8' });
          res.end('SSRF_TARGET_21_OK');
          return;
        }
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
        res.end(`<!doctype html>
<html>
<head><title>AVK Check 21</title></head>
<body>
  <img id="probe-img" src="/pixel.png?t=${Date.now()}" onload="window.__imgState='loaded'" onerror="window.__imgState='blocked'" />
</body>
</html>`);
      });
      await new Promise((resolve) => srv21.listen(0, '127.0.0.1', resolve));
      const { port: port21 } = srv21.address();

      let av21Id = null;
      try {
        const created = await pumenCall(baseUrl, 'preset.create', {
          name: 'E2E-Check21-NetGuard',
          preset: 'headless',
        });
        assert(created.ok && created.data.id, `create check21 avatar failed: ${JSON.stringify(created)}`);
        const prof = created.data;
        av21Id = prof.id;
        prof.network.use_local_proxy = true;
        const saved = await pumenCall(baseUrl, 'avatar.upsert', { profile: prof });
        assert(saved.ok, `upsert check21 failed: ${JSON.stringify(saved)}`);

        const launched = await pumenCall(baseUrl, 'avatar.launch', { avatar_id: av21Id });
        assert(
          launched.ok && launched.data.running && launched.data.local_proxy_port > 0,
          `launch check21 failed: ${JSON.stringify(launched)}`
        );
        const proxyPort = launched.data.local_proxy_port;

        // 1) Block resource type "image" and verify real browser img.onerror
        const blkOn = await pumenCall(baseUrl, 'proxy.set_resource_block', {
          avatar_id: av21Id,
          blocked_resource_types: ['image'],
        });
        assert(blkOn.ok, `proxy.set_resource_block(image) failed: ${JSON.stringify(blkOn)}`);

        await pumenCall(baseUrl, 'tab.navigate', {
          avatar_id: av21Id,
          url: `http://127.0.0.1:${port21}/img-blocked`,
        });
        await pumenCall(baseUrl, 'page.wait_for', {
          avatar_id: av21Id,
          wait_script: 'Boolean(window.__imgState)',
          timeout_ms: 6000,
        });
        const stateBlocked = await pumenCall(baseUrl, 'debug.eval', {
          avatar_id: av21Id,
          expression: 'window.__imgState',
        });
        assert(
          stateBlocked.ok && stateBlocked.data.value === 'blocked',
          `expected image blocked (onerror), got: ${JSON.stringify(stateBlocked)}`
        );

        // Clear resource block and verify image loads again
        const blkOff = await pumenCall(baseUrl, 'proxy.set_resource_block', {
          avatar_id: av21Id,
          blocked_resource_types: [],
        });
        assert(blkOff.ok, `proxy.set_resource_block([]) failed: ${JSON.stringify(blkOff)}`);

        await pumenCall(baseUrl, 'tab.navigate', {
          avatar_id: av21Id,
          url: `http://127.0.0.1:${port21}/img-allowed`,
        });
        await pumenCall(baseUrl, 'page.wait_for', {
          avatar_id: av21Id,
          wait_script: 'Boolean(window.__imgState)',
          timeout_ms: 6000,
        });
        const stateLoaded = await pumenCall(baseUrl, 'debug.eval', {
          avatar_id: av21Id,
          expression: 'window.__imgState',
        });
        assert(
          stateLoaded.ok && stateLoaded.data.value === 'loaded',
          `expected image loaded after clearing block, got: ${JSON.stringify(stateLoaded)}`
        );

        // 2) Post-DNS SSRF Guard: enable -> private loopback IP returns 403 -> disable -> returns 200
        const ssrfOn = await pumenCall(baseUrl, 'proxy.set_ssrf_guard', {
          avatar_id: av21Id,
          block_private_networks: true,
        });
        assert(ssrfOn.ok, `proxy.set_ssrf_guard(true) failed: ${JSON.stringify(ssrfOn)}`);

        const blockedResp = await httpViaProxy(proxyPort, `http://127.0.0.1:${port21}/ssrf-ping`);
        assert(
          blockedResp.status === 403,
          `expected 403 from SSRF guard on private IP, got ${blockedResp.status}: ${blockedResp.body}`
        );

        const ssrfOff = await pumenCall(baseUrl, 'proxy.set_ssrf_guard', {
          avatar_id: av21Id,
          block_private_networks: false,
          blocked_cidrs: [],
        });
        assert(ssrfOff.ok, `proxy.set_ssrf_guard(false) failed: ${JSON.stringify(ssrfOff)}`);

        const allowedResp = await httpViaProxy(proxyPort, `http://127.0.0.1:${port21}/ssrf-ping`);
        assert(
          allowedResp.status === 200 && allowedResp.body.includes('SSRF_TARGET_21_OK'),
          `expected 200 after disabling SSRF guard, got ${allowedResp.status}: ${allowedResp.body}`
        );

        return `image_block=blocked->loaded, ssrf_guard=403->200(proxy=${proxyPort})`;
      } finally {
        if (av21Id) {
          try { await pumenCall(baseUrl, 'avatar.stop', { avatar_id: av21Id }); } catch (_) {}
        }
        await new Promise((resolve) => srv21.close(resolve));
      }
    });

    await runCheck('22. Smooth Agent Input + Deterministic Time-Freeze (__avkPump) + Forensic Mirror + Visual Pixel Diff', async () => {
      const badgePng = makeSolidPng(32, 32, 90, 112, 82);
      const srv22 = http.createServer((req, res) => {
        if (req.url === '/badge.png') {
          res.writeHead(200, { 'Content-Type': 'image/png' });
          res.end(badgePng);
          return;
        }
        if (req.url === '/theme.css') {
          res.writeHead(200, { 'Content-Type': 'text/css; charset=utf-8' });
          res.end('body{margin:0;padding:16px;font-family:sans-serif;background:#f4f7f2;} .banner{width:360px;height:140px;background:#5A7052;color:#fff;padding:16px;font-size:24px;}');
          return;
        }
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
        res.end(`<!doctype html>
<html>
<head>
  <title>AVK Check 22</title>
  <link rel="stylesheet" href="/theme.css" />
</head>
<body>
  <div id="banner" class="banner">AVK_VISUAL_BASELINE</div>
  <img src="/badge.png" width="32" height="32" alt="badge" />
  <div style="margin:12px 0;">
    <input id="in-fill" type="text" value="stale" style="width:200px;height:28px;" />
    <select id="sel-opt" style="height:28px;">
      <option value="alpha">Alpha</option>
      <option value="beta">Beta</option>
    </select>
    <button id="btn-dbl" type="button" style="padding:6px 14px;" ondblclick="window.__dblHits=(window.__dblHits||0)+1">DoubleMe</button>
  </div>
  <div style="height:2400px;background:linear-gradient(#eef3eb,#dce5d8);">Scrollable Canvas</div>
</body>
</html>`);
      });
      await new Promise((resolve) => srv22.listen(0, '127.0.0.1', resolve));
      const { port: port22 } = srv22.address();

      let av22Id = null;
      try {
        const created = await pumenCall(baseUrl, 'preset.create', {
          name: 'E2E-Check22-InputMirrorDiff',
          preset: 'headless',
        });
        assert(created.ok && created.data.id, `create check22 avatar failed: ${JSON.stringify(created)}`);
        const prof = created.data;
        av22Id = prof.id;
        prof.identity.deterministic_freeze = true;
        prof.identity.freeze_epoch_ms = 1700000000000;
        prof.identity.freeze_seed = 42;
        prof.identity.freeze_css_animations = true;
        const saved = await pumenCall(baseUrl, 'avatar.upsert', { profile: prof });
        assert(saved.ok, `upsert check22 failed: ${JSON.stringify(saved)}`);

        const launched = await pumenCall(baseUrl, 'avatar.launch', { avatar_id: av22Id });
        assert(launched.ok && launched.data.running, `launch check22 failed: ${JSON.stringify(launched)}`);

        const nav = await pumenCall(baseUrl, 'tab.navigate', {
          avatar_id: av22Id,
          url: `http://127.0.0.1:${port22}/page22`,
        });
        assert(nav.ok, `navigate check22 failed: ${JSON.stringify(nav)}`);
        await pumenCall(baseUrl, 'page.wait_for', {
          avatar_id: av22Id,
          selector: '#btn-dbl',
          timeout_ms: 6000,
        });

        // 1) Deterministic Time-Freeze & page.time_pump (window.__avkPump)
        const preTime = await pumenCall(baseUrl, 'debug.eval', {
          avatar_id: av22Id,
          expression: '(() => { window.__rafCount = 0; requestAnimationFrame(() => { window.__rafCount += 1; }); return { now: Date.now(), hasPump: typeof window.__avkPump === "function" }; })()',
        });
        assert(
          preTime.ok && preTime.data.value.hasPump === true && preTime.data.value.now === 1700000000000,
          `deterministic freeze not active: ${JSON.stringify(preTime)}`
        );

        const pumped = await pumenCall(baseUrl, 'page.time_pump', {
          avatar_id: av22Id,
          dt_ms: 16,
          frames: 3,
        });
        assert(pumped.ok, `page.time_pump failed: ${JSON.stringify(pumped)}`);

        const postTime = await pumenCall(baseUrl, 'debug.eval', {
          avatar_id: av22Id,
          expression: '({ now: Date.now(), raf: window.__rafCount })',
        });
        assert(
          postTime.ok && postTime.data.value.now === 1700000000048 && postTime.data.value.raf >= 1,
          `time_pump clock/rAF mismatch: ${JSON.stringify(postTime)}`
        );

        // 2) Smooth/paced agent.act (fill + select_option + double_click) + agent.scroll_wheel
        const actFill = await pumenCall(baseUrl, 'agent.act', {
          avatar_id: av22Id,
          target: '#in-fill',
          action: 'fill',
          value: 'smooth_filled_22',
          smooth: true,
          wait_actionable: true,
        });
        assert(actFill.ok, `agent.act fill failed: ${JSON.stringify(actFill)}`);

        const actSelect = await pumenCall(baseUrl, 'agent.act', {
          avatar_id: av22Id,
          target: '#sel-opt',
          action: 'select_option',
          value: 'beta',
          wait_actionable: true,
        });
        assert(actSelect.ok, `agent.act select_option failed: ${JSON.stringify(actSelect)}`);

        const actDbl = await pumenCall(baseUrl, 'agent.act', {
          avatar_id: av22Id,
          target: '#btn-dbl',
          action: 'double_click',
          smooth: true,
          wait_actionable: true,
        });
        assert(actDbl.ok, `agent.act double_click failed: ${JSON.stringify(actDbl)}`);

        const wheel = await pumenCall(baseUrl, 'agent.scroll_wheel', {
          avatar_id: av22Id,
          x: 200,
          y: 200,
          delta_y: 400,
          smooth: true,
        });
        assert(wheel.ok, `agent.scroll_wheel failed: ${JSON.stringify(wheel)}`);
        await new Promise((r) => setTimeout(r, 200));

        const actState = await pumenCall(baseUrl, 'debug.eval', {
          avatar_id: av22Id,
          expression: '({ input: document.getElementById("in-fill").value, sel: document.getElementById("sel-opt").value, dbl: window.__dblHits || 0, sy: window.scrollY })',
        });
        assert(
          actState.ok &&
            actState.data.value.input === 'smooth_filled_22' &&
            actState.data.value.sel === 'beta' &&
            actState.data.value.dbl >= 1 &&
            actState.data.value.sy > 0,
          `smooth agent input state mismatch: ${JSON.stringify(actState)}`
        );

        // 3) Forensic Site Mirror (mirror-manifest.json, SHA-256, magic-byte check)
        const mirrorDir = path.join(tmpRoot, 'mirror-22');
        const mir = await pumenCall(baseUrl, 'page.mirror_capture', {
          avatar_id: av22Id,
          out_dir: mirrorDir,
          max_assets: 16,
        });
        assert(
          mir.ok && mir.data && mir.data.manifest_path && fs.existsSync(mir.data.manifest_path),
          `page.mirror_capture failed: ${JSON.stringify(mir)}`
        );
        const manifest = JSON.parse(fs.readFileSync(mir.data.manifest_path, 'utf8'));
        assert(
          Array.isArray(manifest.assets) &&
            manifest.assets.length >= 1 &&
            manifest.assets.every((a) => /^[0-9a-f]{64}$/.test(a.sha256) && a.magic_ok === true),
          `mirror-manifest.json invalid sha256/magic: ${JSON.stringify(manifest)}`
        );

        // 4) Quantitative Visual Pixel Diff (identical = 0%, changed > 0%, non-blank)
        await pumenCall(baseUrl, 'page.scroll', { avatar_id: av22Id, y: 0 });
        const shotA = await pumenCall(baseUrl, 'debug.screenshot', { avatar_id: av22Id, format: 'png' });
        assert(shotA.ok && shotA.data.base64, `shotA failed: ${JSON.stringify(shotA)}`);

        const diffSame = await pumenCall(baseUrl, 'snapshot.visual_diff', {
          avatar_id: av22Id,
          image_a_base64: shotA.data.base64,
          image_b_base64: shotA.data.base64,
        });
        assert(
          diffSame.ok &&
            diffSame.data.identical === true &&
            diffSame.data.mean_diff_pct === 0 &&
            diffSame.data.blank_frame_a === false &&
            diffSame.data.blank_frame_b === false,
          `visual_diff identical check failed: ${JSON.stringify(diffSame)}`
        );

        await pumenCall(baseUrl, 'debug.eval', {
          avatar_id: av22Id,
          expression: '(() => { const b = document.getElementById("banner"); b.style.background = "#c62828"; b.style.width = "700px"; b.style.height = "360px"; b.textContent = "CHANGED_VISUAL_22"; })()',
        });
        const shotB = await pumenCall(baseUrl, 'debug.screenshot', { avatar_id: av22Id, format: 'png' });
        assert(shotB.ok && shotB.data.base64, `shotB failed: ${JSON.stringify(shotB)}`);

        const diffChg = await pumenCall(baseUrl, 'snapshot.visual_diff', {
          avatar_id: av22Id,
          image_a_base64: shotA.data.base64,
          image_b_base64: shotB.data.base64,
        });
        assert(
          diffChg.ok &&
            diffChg.data.identical === false &&
            diffChg.data.mean_diff_pct > 0 &&
            diffChg.data.changed_cells > 0 &&
            diffChg.data.blank_frame_b === false,
          `visual_diff changed check failed: ${JSON.stringify(diffChg)}`
        );

        return `pump=+48ms/raf=${postTime.data.value.raf}, act=fill+select+dbl+wheel(sy=${Math.round(actState.data.value.sy)}), mirror_assets=${manifest.assets.length}, vdiff=0%->${diffChg.data.mean_diff_pct.toFixed(2)}%`;
      } finally {
        if (av22Id) {
          try { await pumenCall(baseUrl, 'avatar.stop', { avatar_id: av22Id }); } catch (_) {}
        }
        await new Promise((resolve) => srv22.close(resolve));
      }
    });

    await runCheck('23. In-Page Shadow-DOM M3 DevTools + Offline system.doctor + system.env_keys', async () => {
      const srv23 = http.createServer((_req, res) => {
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
        res.end('<!doctype html><html><head><title>AVK Check 23</title></head><body><h1>DevTools Host Check</h1></body></html>');
      });
      await new Promise((resolve) => srv23.listen(0, '127.0.0.1', resolve));
      const { port: port23 } = srv23.address();

      let av23Id = null;
      try {
        const created = await pumenCall(baseUrl, 'preset.create', {
          name: 'E2E-Check23-DevTools',
          preset: 'headless',
        });
        assert(created.ok && created.data.id, `create check23 avatar failed: ${JSON.stringify(created)}`);
        av23Id = created.data.id;

        const launched = await pumenCall(baseUrl, 'avatar.launch', { avatar_id: av23Id });
        assert(launched.ok && launched.data.running, `launch check23 failed: ${JSON.stringify(launched)}`);

        await pumenCall(baseUrl, 'tab.navigate', {
          avatar_id: av23Id,
          url: `http://127.0.0.1:${port23}/`,
        });
        await pumenCall(baseUrl, 'page.wait_for', {
          avatar_id: av23Id,
          selector: 'h1',
          timeout_ms: 6000,
        });

        // 1) Toggle In-Page Shadow-DOM M3 DevTools ("慧眼浮窗")
        const tog = await pumenCall(baseUrl, 'debug.toggle_inpage_devtools', {
          avatar_id: av23Id,
          enable: true,
        });
        assert(tog.ok, `debug.toggle_inpage_devtools failed: ${JSON.stringify(tog)}`);

        const mounted = await pumenCall(baseUrl, 'debug.eval', {
          avatar_id: av23Id,
          expression: '(() => { const h = document.getElementById("__avk_devtools_host__") || document.getElementById("__avk-devtools-host__"); return Boolean(h && h.shadowRoot); })()',
        });
        assert(
          mounted.ok && mounted.data.value === true,
          `in-page Shadow-DOM devtools host not mounted: ${JSON.stringify(mounted)}`
        );

        // 2) Offline system.doctor
        const doc = await pumenCall(baseUrl, 'system.doctor');
        assert(
          doc.ok && doc.data && Array.isArray(doc.data.checks) && doc.data.checks.length >= 1,
          `system.doctor failed: ${JSON.stringify(doc)}`
        );

        // 3) system.env_keys (must list AVK_DEMO_SECRET name, NEVER its value)
        const envRes = await pumenCall(baseUrl, 'system.env_keys');
        assert(envRes.ok && envRes.data, `system.env_keys failed: ${JSON.stringify(envRes)}`);
        const envText = JSON.stringify(envRes.data);
        assert(envText.includes('AVK_DEMO_SECRET'), `system.env_keys missing AVK_DEMO_SECRET: ${envText}`);
        assert(!envText.includes(demoSecretValue), 'system.env_keys leaked secret value!');

        return `devtools_shadow_dom=mounted, doctor_checks=${doc.data.checks.length}(ok=${doc.data.ok}), env_keys=names_only`;
      } finally {
        if (av23Id) {
          try { await pumenCall(baseUrl, 'avatar.stop', { avatar_id: av23Id }); } catch (_) {}
        }
        await new Promise((resolve) => srv23.close(resolve));
      }
    });

    await runCheck('24. Action Recorder ($AVK_* Scrubbing + JS/Python Export + Replay) & MCP --list-tools / --tools / annotations', async () => {
      const srv24 = http.createServer((_req, res) => {
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
        res.end('<!doctype html><html><head><title>AVK Check 24</title></head><body><input id="sec-input" type="text" value="" /></body></html>');
      });
      await new Promise((resolve) => srv24.listen(0, '127.0.0.1', resolve));
      const { port: port24 } = srv24.address();

      let av24Id = null;
      let scriptId = null;
      try {
        const created = await pumenCall(baseUrl, 'preset.create', {
          name: 'E2E-Check24-Recorder',
          preset: 'headless',
        });
        assert(created.ok && created.data.id, `create check24 avatar failed: ${JSON.stringify(created)}`);
        av24Id = created.data.id;

        const launched = await pumenCall(baseUrl, 'avatar.launch', { avatar_id: av24Id });
        assert(launched.ok && launched.data.running, `launch check24 failed: ${JSON.stringify(launched)}`);

        await pumenCall(baseUrl, 'tab.navigate', {
          avatar_id: av24Id,
          url: `http://127.0.0.1:${port24}/rec`,
        });
        await pumenCall(baseUrl, 'page.wait_for', {
          avatar_id: av24Id,
          selector: '#sec-input',
          timeout_ms: 6000,
        });

        // 1) Start recording -> perform action carrying AVK_DEMO_SECRET value -> stop & save
        const recStart = await pumenCall(baseUrl, 'script.record_start', {
          avatar_id: av24Id,
          name: 'e2e-secret-flow-24',
          description: 'E2E Check 24 deterministic replay with secret scrubbing',
        });
        assert(recStart.ok, `script.record_start failed: ${JSON.stringify(recStart)}`);

        const fillSecret = await pumenCall(baseUrl, 'agent.act', {
          avatar_id: av24Id,
          target: '#sec-input',
          action: 'fill',
          value: demoSecretValue,
        });
        assert(fillSecret.ok, `recorded agent.act fill failed: ${JSON.stringify(fillSecret)}`);

        const recStop = await pumenCall(baseUrl, 'script.record_stop', {
          save: true,
          name: 'e2e-secret-flow-24',
        });
        assert(recStop.ok && recStop.data, `script.record_stop failed: ${JSON.stringify(recStop)}`);
        const savedScript = recStop.data.script || recStop.data;
        scriptId = savedScript.id;
        assert(scriptId, `script.record_stop missing saved script id: ${JSON.stringify(recStop)}`);

        const savedJson = JSON.stringify(savedScript);
        assert(
          savedJson.includes('$AVK_DEMO_SECRET') || savedJson.includes('${AVK_DEMO_SECRET}'),
          `saved script did not scrub secret into $AVK_DEMO_SECRET: ${savedJson}`
        );
        assert(!savedJson.includes(demoSecretValue), 'saved script persisted plaintext secret!');

        const slist = await pumenCall(baseUrl, 'script.list');
        const scriptsArr = Array.isArray(slist.data) ? slist.data : slist.data?.scripts;
        assert(
          slist.ok && Array.isArray(scriptsArr) && scriptsArr.some((s) => s.id === scriptId),
          `script.list missing saved script ${scriptId}: ${JSON.stringify(slist)}`
        );

        // 2) Export JS + Python scripts and syntax-check both
        const expJs = await pumenCall(baseUrl, 'script.export', {
          id: scriptId,
          format: 'js',
          pumen_port: daemonPort,
        });
        const jsCode = expJs.data?.code || expJs.data?.content || expJs.data?.script || (typeof expJs.data === 'string' ? expJs.data : '');
        assert(
          expJs.ok && jsCode.includes('AVK_DEMO_SECRET') && !jsCode.includes(demoSecretValue),
          `script.export(js) failed or leaked secret: ${JSON.stringify(expJs)}`
        );
        const jsOut = path.join(tmpRoot, 'replay-24.mjs');
        fs.writeFileSync(jsOut, jsCode, 'utf8');
        const jsCheck = spawnSync(process.execPath, ['--check', jsOut], { encoding: 'utf8' });
        assert(jsCheck.status === 0, `exported JS syntax invalid: ${jsCheck.stderr}`);

        const expPy = await pumenCall(baseUrl, 'script.export', {
          id: scriptId,
          format: 'python',
          pumen_port: daemonPort,
        });
        const pyCode = expPy.data?.code || expPy.data?.content || expPy.data?.script || (typeof expPy.data === 'string' ? expPy.data : '');
        assert(
          expPy.ok && pyCode.includes('AVK_DEMO_SECRET') && !pyCode.includes(demoSecretValue),
          `script.export(python) failed or leaked secret: ${JSON.stringify(expPy)}`
        );
        const pyOut = path.join(tmpRoot, 'replay_24.py');
        fs.writeFileSync(pyOut, pyCode, 'utf8');
        const pyCheck = spawnSync('py', ['-3.11', '-m', 'py_compile', pyOut], { encoding: 'utf8' });
        assert(pyCheck.status === 0, `exported Python syntax invalid: ${pyCheck.stderr}`);

        // 3) Clear input and replay deterministically via script.run
        await pumenCall(baseUrl, 'debug.eval', {
          avatar_id: av24Id,
          expression: 'document.getElementById("sec-input").value = ""',
        });
        const runRes = await pumenCall(baseUrl, 'script.run', {
          id: scriptId,
          avatar_id: av24Id,
          stop_on_error: true,
        });
        assert(runRes.ok, `script.run failed: ${JSON.stringify(runRes)}`);

        const replayedVal = await pumenCall(baseUrl, 'debug.eval', {
          avatar_id: av24Id,
          expression: 'document.getElementById("sec-input").value',
        });
        assert(
          replayedVal.ok && replayedVal.data.value === demoSecretValue,
          `replayed secret mismatch: ${JSON.stringify(replayedVal)}`
        );

        const delRes = await pumenCall(baseUrl, 'script.delete', { id: scriptId });
        assert(delRes.ok, `script.delete failed: ${JSON.stringify(delRes)}`);
        scriptId = null;

        // 4) avk-mcp --list-tools + --tools filtering + annotations verification
        const listToolsProc = spawnSync(mcpExe, ['--list-tools'], { encoding: 'utf8', timeout: 10000 });
        assert(listToolsProc.status === 0, `avk-mcp --list-tools failed: ${listToolsProc.stderr}`);
        const catalogJson = JSON.parse(listToolsProc.stdout);
        assert(
          catalogJson.total === 108 && Array.isArray(catalogJson.tools) && catalogJson.tools.length === 108,
          `expected 108 tools from --list-tools, got ${catalogJson.total}`
        );
        assert(
          catalogJson.tools.every((t) => t.annotations && typeof t.annotations.readOnlyHint === 'boolean'),
          'missing MCP annotations in --list-tools output'
        );

        const filteredInput = [
          JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'initialize', params: { protocolVersion: '2024-11-05', clientInfo: { name: 'e2e24', version: '1' }, capabilities: {} } }),
          JSON.stringify({ jsonrpc: '2.0', id: 2, method: 'tools/list', params: {} }),
          JSON.stringify({ jsonrpc: '2.0', id: 3, method: 'tools/call', params: { name: 'avk_system_doctor', arguments: {} } }),
          JSON.stringify({ jsonrpc: '2.0', id: 4, method: 'tools/call', params: { name: 'avk_ping', arguments: {} } }),
        ].join('\n') + '\n';

        const filteredRun = spawnSync(
          mcpExe,
          ['--stdio', '--tier', 'readonly', '--tools', 'avk_page_markdown,avk_system_doctor', '--pumen-url', baseUrl],
          { input: filteredInput, encoding: 'utf8', timeout: 10000 }
        );
        assert(filteredRun.status === 0, `filtered avk-mcp exited ${filteredRun.status}: ${filteredRun.stderr}`);
        const flines = filteredRun.stdout.trim().split(/\r?\n/).map((l) => JSON.parse(l));
        assert(flines.length >= 4, `expected 4 filtered MCP replies, got ${flines.length}`);
        const ftools = flines[1].result.tools;
        assert(
          ftools.length === 2 &&
            ftools.some((t) => t.name === 'avk_page_markdown' && t.annotations?.readOnlyHint === true) &&
            ftools.some((t) => t.name === 'avk_system_doctor' && t.annotations?.readOnlyHint === true),
          `filtered tools/list mismatch: ${JSON.stringify(ftools)}`
        );
        assert(flines[2].result.isError === false, `allowed avk_system_doctor failed: ${JSON.stringify(flines[2])}`);
        assert(flines[3].result.isError === true || flines[3].error, `unlisted avk_ping was not rejected: ${JSON.stringify(flines[3])}`);

        return `scrub=$AVK_DEMO_SECRET, export=js+py(syntax_ok), replay=ok, mcp_list_tools=108, mcp_filtered=2(annotations=ok)`;
      } finally {
        if (scriptId) {
          try { await pumenCall(baseUrl, 'script.delete', { id: scriptId }); } catch (_) {}
        }
        if (av24Id) {
          try { await pumenCall(baseUrl, 'avatar.stop', { avatar_id: av24Id }); } catch (_) {}
        }
        await new Promise((resolve) => srv24.close(resolve));
      }
    });

    await runCheck('25. Real Playwright Firefox WebDriver BiDi Deep Control (eval + cookie + markdown/structured/state + PNG + bidi.raw + snapshot freeze/restore)', async () => {
      const srv25 = http.createServer((_req, res) => {
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
        res.end(`<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>AVK Firefox BiDi 25</title>
  <meta name="description" content="Playwright Firefox WebDriver BiDi verification page" />
  <meta property="og:title" content="Avalokite Firefox BiDi OG 25" />
  <meta property="og:type" content="article" />
  <script type="application/ld+json">{"@context":"https://schema.org","@type":"Article","headline":"AVK_FIREFOX_JSONLD_25"}</script>
</head>
<body>
  <nav><a href="/home">FX_CLUTTER_NAV_25</a></nav>
  <main>
    <article>
      <h1>AVK_FIREFOX_BIDI_25</h1>
      <p>This Playwright Firefox WebDriver BiDi deep-control article body contains rich clean prose long enough to exceed the clutter pruning fallback threshold so headings and body prose remain cleanly preserved during extraction.</p>
    </article>
  </main>
</body>
</html>`);
      });
      await new Promise((resolve) => srv25.listen(0, '127.0.0.1', resolve));
      const { port: port25 } = srv25.address();

      let av25Id = null;
      let av25Running = false;
      try {
        const kRes = await pumenCall(baseUrl, 'kernel.list');
        assert(kRes.ok && Array.isArray(kRes.data), `kernel.list failed: ${JSON.stringify(kRes)}`);
        const fxKernel =
          kRes.data.find(
            (k) =>
              k.kind === 'gecko' &&
              k.source === 'playwright' &&
              String(k.id || '').toLowerCase().includes('firefox')
          ) ||
          kRes.data.find((k) => k.kind === 'gecko' && String(k.name || '').toLowerCase().includes('firefox')) ||
          kRes.data.find((k) => k.kind === 'gecko');
        assert(
          fxKernel && fxKernel.executable_path,
          `Playwright firefox-* (gecko) kernel not discovered in kernel.list: ${JSON.stringify(kRes.data)}`
        );

        const created = await pumenCall(baseUrl, 'preset.create', {
          name: 'E2E-Check25-FirefoxBiDi',
          preset: 'headless',
        });
        assert(created.ok && created.data && created.data.id, `create check25 avatar failed: ${JSON.stringify(created)}`);
        const prof = created.data;
        av25Id = prof.id;
        prof.kernel.kind = 'gecko';
        prof.kernel.kernel_id = fxKernel.id;
        prof.kernel.executable_path = fxKernel.executable_path;
        prof.kernel.recipe_id = fxKernel.recipe_id || 'firefox-gecko';
        prof.kernel.extra_args = [];
        prof.window.mode = 'headless';
        const saved = await pumenCall(baseUrl, 'avatar.upsert', { profile: prof });
        assert(saved.ok, `upsert check25 gecko avatar failed: ${JSON.stringify(saved)}`);

        // 1) Launch isolated headless Firefox via avatar.launch
        const launched = await pumenCall(baseUrl, 'avatar.launch', { avatar_id: av25Id });
        assert(
          launched.ok && launched.data && launched.data.running && launched.data.pid > 0,
          `launch check25 Firefox failed: ${JSON.stringify(launched)}`
        );
        av25Running = true;

        // 2) Verify bidi.status
        const bidiSt = await pumenCall(baseUrl, 'bidi.status', { avatar_id: av25Id });
        assert(
          bidiSt.ok &&
            bidiSt.data &&
            bidiSt.data.connected === true &&
            bidiSt.data.protocol === 'webdriver_bidi' &&
            String(bidiSt.data.browser_name || '').toLowerCase().includes('firefox'),
          `bidi.status mismatch: ${JSON.stringify(bidiSt)}`
        );

        // 3) Navigate & verify DOM via debug.eval
        const targetUrl = `http://127.0.0.1:${port25}/bidi-page`;
        const nav = await pumenCall(baseUrl, 'tab.navigate', { avatar_id: av25Id, url: targetUrl });
        assert(nav.ok, `Firefox tab.navigate failed: ${JSON.stringify(nav)}`);
        await new Promise((r) => setTimeout(r, 400));

        const h1Eval = await pumenCall(baseUrl, 'debug.eval', {
          avatar_id: av25Id,
          expression: "document.querySelector('h1').textContent",
        });
        assert(
          h1Eval.ok && h1Eval.data && h1Eval.data.value === 'AVK_FIREFOX_BIDI_25',
          `Firefox debug.eval h1 mismatch: ${JSON.stringify(h1Eval)}`
        );

        // 4) Cookie inject & readback via BiDi storage.setCookie / storage.getCookies
        const setCk = await pumenCall(baseUrl, 'cookie.set', {
          avatar_id: av25Id,
          cookie: {
            name: 'avk_fx_bidi',
            value: 'gecko_tok_25',
            domain: '127.0.0.1',
            path: '/',
            url: targetUrl,
          },
        });
        assert(setCk.ok && setCk.data && setCk.data.injected >= 1, `Firefox cookie.set failed: ${JSON.stringify(setCk)}`);

        const listCk = await pumenCall(baseUrl, 'cookie.list', { avatar_id: av25Id });
        assert(
          listCk.ok &&
            Array.isArray(listCk.data) &&
            listCk.data.some((c) => c.name === 'avk_fx_bidi' && c.value === 'gecko_tok_25'),
          `Firefox cookie.list missing injected cookie: ${JSON.stringify(listCk)}`
        );

        // 5) page.markdown + page.structured_data + page.state on Firefox
        const md = await pumenCall(baseUrl, 'page.markdown', { avatar_id: av25Id, strip_mode: 'clutter' });
        assert(
          md.ok && md.data && typeof md.data.markdown === 'string' && md.data.markdown.includes('AVK_FIREFOX_BIDI_25'),
          `Firefox page.markdown failed: ${JSON.stringify(md)}`
        );

        const sd = await pumenCall(baseUrl, 'page.structured_data', { avatar_id: av25Id });
        const fxOgTitle = sd.data?.open_graph?.['og:title'] || sd.data?.open_graph?.title;
        assert(
          sd.ok &&
            sd.data &&
            Array.isArray(sd.data.json_ld) &&
            sd.data.json_ld.some((j) => j.headline === 'AVK_FIREFOX_JSONLD_25') &&
            fxOgTitle === 'Avalokite Firefox BiDi OG 25',
          `Firefox page.structured_data mismatch: ${JSON.stringify(sd)}`
        );

        const pState = await pumenCall(baseUrl, 'page.state', { avatar_id: av25Id });
        assert(
          pState.ok &&
            pState.data &&
            String(pState.data.url || '').includes('/bidi-page') &&
            pState.data.title === 'AVK Firefox BiDi 25',
          `Firefox page.state mismatch: ${JSON.stringify(pState)}`
        );

        // 6) Real PNG screenshot via BiDi browsingContext.captureScreenshot
        const shot = await pumenCall(baseUrl, 'debug.screenshot', { avatar_id: av25Id, format: 'png' });
        assert(
          shot.ok &&
            shot.data &&
            typeof shot.data.base64 === 'string' &&
            shot.data.base64.length > 500 &&
            shot.data.base64.startsWith('iVBORw0KGgo'),
          `Firefox debug.screenshot invalid: ${JSON.stringify(shot).slice(0, 300)}`
        );

        // 7) Raw BiDi command (browsingContext.getTree)
        const rawTree = await pumenCall(baseUrl, 'bidi.raw', {
          avatar_id: av25Id,
          method: 'browsingContext.getTree',
          params: {},
        });
        assert(
          rawTree.ok && rawTree.data && Array.isArray(rawTree.data.contexts) && rawTree.data.contexts.length >= 1,
          `bidi.raw browsingContext.getTree failed: ${JSON.stringify(rawTree)}`
        );

        // 8) snapshot.freeze -> stop Firefox -> relaunch Firefox -> snapshot.restore -> verify tab & cookie
        const snap = await pumenCall(baseUrl, 'snapshot.freeze', {
          avatar_id: av25Id,
          name: 'e2e-firefox-bidi-25',
          include_files: false,
        });
        assert(snap.ok && snap.data && snap.data.id && snap.data.cookie_count >= 1, `Firefox snapshot.freeze failed: ${JSON.stringify(snap)}`);
        const snapId = snap.data.id;

        const stop1 = await pumenCall(baseUrl, 'avatar.stop', { avatar_id: av25Id });
        assert(stop1.ok, `Firefox first stop failed: ${JSON.stringify(stop1)}`);
        av25Running = false;
        await new Promise((r) => setTimeout(r, 400));

        const relaunched = await pumenCall(baseUrl, 'avatar.launch', { avatar_id: av25Id });
        assert(
          relaunched.ok && relaunched.data && relaunched.data.running && relaunched.data.pid > 0,
          `Firefox relaunch failed: ${JSON.stringify(relaunched)}`
        );
        av25Running = true;

        const rest = await pumenCall(baseUrl, 'snapshot.restore', { snapshot_id: snapId });
        const restPayload = rest.data?.cdp || rest.data?.bidi || rest.data;
        assert(
          rest.ok && restPayload && restPayload.cookies_restored >= 1,
          `Firefox snapshot.restore failed: ${JSON.stringify(rest)}`
        );
        await new Promise((r) => setTimeout(r, 500));

        const restoredTabs = await pumenCall(baseUrl, 'tab.list', { avatar_id: av25Id });
        assert(
          restoredTabs.ok &&
            Array.isArray(restoredTabs.data) &&
            restoredTabs.data.some((t) => String(t.url || '').includes('/bidi-page')),
          `restored Firefox tab missing /bidi-page: ${JSON.stringify(restoredTabs)}`
        );

        const restoredCookies = await pumenCall(baseUrl, 'cookie.list', { avatar_id: av25Id });
        assert(
          restoredCookies.ok &&
            Array.isArray(restoredCookies.data) &&
            restoredCookies.data.some((c) => c.name === 'avk_fx_bidi' && c.value === 'gecko_tok_25'),
          `restored Firefox cookie missing avk_fx_bidi: ${JSON.stringify(restoredCookies)}`
        );

        // 9) Clean stop & verify zero lingering processes
        const stopFinal = await pumenCall(baseUrl, 'avatar.stop', { avatar_id: av25Id });
        assert(stopFinal.ok, `Firefox final stop failed: ${JSON.stringify(stopFinal)}`);
        av25Running = false;
        await new Promise((r) => setTimeout(r, 400));
        const statesAfter = await pumenCall(baseUrl, 'runtime.states');
        assert(
          statesAfter.ok && Array.isArray(statesAfter.data) && statesAfter.data.length === 0,
          `expected 0 lingering Firefox processes after stop, got: ${JSON.stringify(statesAfter)}`
        );

        return `kernel=${fxKernel.id}, browser=${bidiSt.data.browser_name}, png_b64=${shot.data.base64.length}, snap_restore=tab+cookie_ok, active_after=0`;
      } finally {
        if (av25Id && av25Running) {
          try { await pumenCall(baseUrl, 'avatar.stop', { avatar_id: av25Id }); } catch (_) {}
        }
        await new Promise((resolve) => srv25.close(resolve));
      }
    });

    await runCheck('26. Pure-Rust Zero-Render Fast Fetch (HTTP + Self-Signed HTTPS + gzip + Redirect + CookieJar + Content Negotiation + RFC 8288 Link + SSRF Guard)', async () => {
      const articleCookiesSeen = [];
      const srv26Http = http.createServer((req, res) => {
        const reqPath = (req.url || '/').split('?')[0];
        if (reqPath === '/negotiate') {
          const accept = String(req.headers.accept || '').toLowerCase();
          if (accept.includes('text/markdown')) {
            res.writeHead(200, {
              'Content-Type': 'text/markdown; charset=utf-8',
              Link: '</api-spec.json>; rel="service-desc"; type="application/json"',
              'Cache-Control': 'no-store',
              Vary: 'Accept',
            });
            res.end('# Negotiated Markdown 26\n\nPure-Rust content negotiation payload without launching any browser.');
            return;
          }
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
          res.end('<!doctype html><html><body><h1>Fallback HTML</h1></body></html>');
          return;
        }
        if (reqPath === '/redirect') {
          res.writeHead(302, {
            Location: '/article',
            'Set-Cookie': 'fast_sid=JAR26; Path=/',
          });
          res.end();
          return;
        }
        if (reqPath === '/article') {
          const ck = String(req.headers.cookie || '');
          articleCookiesSeen.push(ck);
          const html = `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>Fast Fetch Article 26</title>
  <meta property="og:title" content="Fast OG Title 26" />
  <script type="application/ld+json">{"@context":"https://schema.org","@type":"Article","headline":"Fast JSONLD Headline 26"}</script>
</head>
<body>
  <nav>CLUTTER_NAV</nav>
  <article>
    <h1>Fast Title 26</h1>
    <p>Pure Rust zero render body text long enough to avoid fallback threshold in clutter pruning mode. Received cookie header value: ${ck || 'none'}. Adding additional clean semantic prose ensures the extracted article body stays comfortably above the minimum clutter stripping character threshold.</p>
  </article>
</body>
</html>`;
          const gzBuf = zlib.gzipSync(Buffer.from(html, 'utf8'));
          res.writeHead(200, {
            'Content-Type': 'text/html; charset=utf-8',
            'Content-Encoding': 'gzip',
            'Content-Length': gzBuf.length,
          });
          res.end(gzBuf);
          return;
        }
        res.writeHead(404, { 'Content-Type': 'text/plain; charset=utf-8' });
        res.end('not found');
      });

      const tlsCreds = generateSelfSignedLoopbackCert();
      const srv26Https = https.createServer(tlsCreds, (_req, res) => {
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
        res.end('<!doctype html><html><head><title>HTTPS Fast 26</title></head><body><h1>HTTPS_FAST_26</h1><p>Self-signed TLS loopback verification.</p></body></html>');
      });

      await new Promise((resolve) => srv26Http.listen(0, '127.0.0.1', resolve));
      await new Promise((resolve) => srv26Https.listen(0, '127.0.0.1', resolve));
      const { port: port26Http } = srv26Http.address();
      const { port: port26Https } = srv26Https.address();

      try {
        // Confirm ZERO browsers running before Check 26
        const statesBefore = await pumenCall(baseUrl, 'runtime.states');
        assert(
          statesBefore.ok && Array.isArray(statesBefore.data) && statesBefore.data.length === 0,
          `Check 26 requires 0 running browsers, found: ${JSON.stringify(statesBefore)}`
        );

        // 1) SSRF guard rejects loopback by default (block_private_networks: true)
        const ssrfDefault = await pumenCall(baseUrl, 'fast.fetch', {
          url: `http://127.0.0.1:${port26Http}/article`,
        });
        assert(
          ssrfDefault.ok === false && /ssrf|private|disallowed/i.test(String(ssrfDefault.error || '')),
          `expected default SSRF rejection on loopback, got: ${JSON.stringify(ssrfDefault)}`
        );

        const ssrfExplicit = await pumenCall(baseUrl, 'fast.fetch', {
          url: `http://127.0.0.1:${port26Http}/article`,
          block_private_networks: true,
        });
        assert(
          ssrfExplicit.ok === false && /ssrf|private|disallowed/i.test(String(ssrfExplicit.error || '')),
          `expected explicit SSRF rejection on loopback, got: ${JSON.stringify(ssrfExplicit)}`
        );

        // 2) Content negotiation + RFC 8288 Link header
        const negRes = await pumenCall(baseUrl, 'fast.fetch', {
          url: `http://127.0.0.1:${port26Http}/negotiate`,
          block_private_networks: false,
          prefer_markdown: true,
        });
        assert(
          negRes.ok &&
            negRes.data &&
            negRes.data.source === 'content_negotiation' &&
            typeof negRes.data.markdown === 'string' &&
            negRes.data.markdown.includes('Negotiated Markdown 26') &&
            Array.isArray(negRes.data.link_headers) &&
            negRes.data.link_headers.some((l) => l && l.rel === 'service-desc'),
          `fast.fetch content negotiation / Link header failed: ${JSON.stringify(negRes)}`
        );

        // 3) Redirect + gzip decompression + clutter stripping + CookieJar persistence
        const redirRes = await pumenCall(baseUrl, 'fast.fetch', {
          url: `http://127.0.0.1:${port26Http}/redirect`,
          block_private_networks: false,
          session_id: 'sess26',
        });
        assert(
          redirRes.ok &&
            redirRes.data &&
            redirRes.data.status === 200 &&
            String(redirRes.data.final_url || '').endsWith('/article') &&
            typeof redirRes.data.markdown === 'string' &&
            redirRes.data.markdown.includes('Fast Title 26') &&
            !redirRes.data.markdown.includes('CLUTTER_NAV') &&
            redirRes.data.cookies_stored >= 1,
          `fast.fetch redirect/gzip/clutter/cookie failed: ${JSON.stringify(redirRes)}`
        );

        // Second request reusing sess26 must send fast_sid=JAR26
        const secondRes = await pumenCall(baseUrl, 'fast.fetch', {
          url: `http://127.0.0.1:${port26Http}/article`,
          block_private_networks: false,
          session_id: 'sess26',
        });
        assert(
          secondRes.ok &&
            secondRes.data &&
            typeof secondRes.data.markdown === 'string' &&
            secondRes.data.markdown.includes('fast_sid=JAR26') &&
            articleCookiesSeen.length >= 2 &&
            articleCookiesSeen[articleCookiesSeen.length - 1].includes('fast_sid=JAR26'),
          `fast.fetch session cookie replay failed: ${JSON.stringify(secondRes)} seen=${JSON.stringify(articleCookiesSeen)}`
        );

        // 4) Structured data extraction (JSON-LD + og:title)
        const structRes = await pumenCall(baseUrl, 'fast.fetch', {
          url: `http://127.0.0.1:${port26Http}/article`,
          mode: 'structured',
          block_private_networks: false,
        });
        const sd26 = structRes.data?.structured_data;
        const og26 = sd26?.open_graph?.['og:title'] || sd26?.open_graph?.title;
        assert(
          structRes.ok &&
            sd26 &&
            Array.isArray(sd26.json_ld) &&
            sd26.json_ld.some((j) => j.headline === 'Fast JSONLD Headline 26') &&
            og26 === 'Fast OG Title 26',
          `fast.fetch structured mode failed: ${JSON.stringify(structRes)}`
        );

        // 5) Real self-signed HTTPS with insecure_tls: true
        const httpsRes = await pumenCall(baseUrl, 'fast.fetch', {
          url: `https://127.0.0.1:${port26Https}/tls26`,
          insecure_tls: true,
          block_private_networks: false,
        });
        assert(
          httpsRes.ok &&
            httpsRes.data &&
            httpsRes.data.status === 200 &&
            typeof httpsRes.data.markdown === 'string' &&
            httpsRes.data.markdown.includes('HTTPS_FAST_26'),
          `fast.fetch self-signed HTTPS failed: ${JSON.stringify(httpsRes)}`
        );

        // 6) fast.session_list lists sess26 and fast.session_clear clears it
        const sessList = await pumenCall(baseUrl, 'fast.session_list');
        const sessArr = Array.isArray(sessList.data) ? sessList.data : sessList.data?.sessions;
        assert(
          sessList.ok && Array.isArray(sessArr) && sessArr.some((s) => s.session_id === 'sess26'),
          `fast.session_list missing sess26: ${JSON.stringify(sessList)}`
        );

        const sessClear = await pumenCall(baseUrl, 'fast.session_clear', { session_id: 'sess26' });
        assert(sessClear.ok, `fast.session_clear failed: ${JSON.stringify(sessClear)}`);

        const sessListAfter = await pumenCall(baseUrl, 'fast.session_list');
        const sessArrAfter = Array.isArray(sessListAfter.data) ? sessListAfter.data : sessListAfter.data?.sessions;
        assert(
          sessListAfter.ok && Array.isArray(sessArrAfter) && !sessArrAfter.some((s) => s.session_id === 'sess26'),
          `sess26 still present after fast.session_clear: ${JSON.stringify(sessListAfter)}`
        );

        // Confirm ZERO browsers launched during Check 26
        const statesAfter = await pumenCall(baseUrl, 'runtime.states');
        assert(
          statesAfter.ok && Array.isArray(statesAfter.data) && statesAfter.data.length === 0,
          `Check 26 must leave 0 browsers running, got: ${JSON.stringify(statesAfter)}`
        );

        return `browsers=0, ssrf=blocked, negotiate=ok(link=service-desc), gzip+redir+cookie=JAR26, structured=ok, https_tls=ok, session_clear=ok`;
      } finally {
        await new Promise((resolve) => srv26Http.close(resolve));
        await new Promise((resolve) => srv26Https.close(resolve));
      }
    });

    await runCheck('27. CDP page.semantic_tree (AXTree [i] + [+N more] Budget) + page.state (HTTP 200 & 404) + page.markdown Content Negotiation', async () => {
      const listItemsHtml = Array.from(
        { length: 20 },
        (_, idx) => `<li>Semantic Accessibility Item ${idx + 1}: Budget truncation probe entry for Avalokite AXTree check 27.</li>`
      ).join('\n');

      const srv27 = http.createServer((req, res) => {
        const reqPath = (req.url || '/').split('?')[0];
        if (reqPath === '/rich') {
          const accept = String(req.headers.accept || '').toLowerCase();
          if (accept.includes('text/markdown')) {
            res.writeHead(200, {
              'Content-Type': 'text/markdown; charset=utf-8',
              'Cache-Control': 'no-store',
              Vary: 'Accept',
            });
            res.end('# Negotiated Rich Markdown 27\n\nReturned directly via Accept: text/markdown content negotiation.');
            return;
          }
          res.writeHead(200, {
            'Content-Type': 'text/html; charset=utf-8',
            'Cache-Control': 'no-store',
            Vary: 'Accept',
          });
          res.end(`<!doctype html>
<html lang="en">
<head><meta charset="utf-8" /><title>AVK Rich Semantic 27</title></head>
<body>
  <main>
    <h1>Avalokite Semantic Heading 27</h1>
    <p><a href="/docs">Documentation Link 27</a> | <a href="/guide">Guide Link 27</a></p>
    <button id="btn-run" type="button">Execute Action 27</button>
    <label><input id="chk-opt" type="checkbox" checked /> Enable AX Mode 27</label>
    <input id="txt-q" type="text" aria-label="Search Query 27" value="avalokite" />
    <ul>
      ${listItemsHtml}
    </ul>
  </main>
</body>
</html>`);
          return;
        }
        if (reqPath === '/missing') {
          res.writeHead(404, {
            'Content-Type': 'text/html; charset=utf-8',
            'Cache-Control': 'no-store',
          });
          res.end('<!doctype html><html><head><title>AVK Missing 404</title></head><body><h1>404 Not Found 27</h1></body></html>');
          return;
        }
        res.writeHead(200, { 'Content-Type': 'text/plain; charset=utf-8' });
        res.end('ok');
      });
      await new Promise((resolve) => srv27.listen(0, '127.0.0.1', resolve));
      const { port: port27 } = srv27.address();

      let av27Id = null;
      try {
        const created = await pumenCall(baseUrl, 'preset.create', {
          name: 'E2E-Check27-SemanticTree',
          preset: 'headless',
        });
        assert(created.ok && created.data && created.data.id, `create check27 avatar failed: ${JSON.stringify(created)}`);
        av27Id = created.data.id;

        const launched = await pumenCall(baseUrl, 'avatar.launch', { avatar_id: av27Id });
        assert(launched.ok && launched.data && launched.data.running, `launch check27 failed: ${JSON.stringify(launched)}`);

        // 1) Navigate to /rich (200 OK)
        const richUrl = `http://127.0.0.1:${port27}/rich`;
        const navRich = await pumenCall(baseUrl, 'tab.navigate', { avatar_id: av27Id, url: richUrl });
        assert(navRich.ok, `navigate /rich failed: ${JSON.stringify(navRich)}`);
        await pumenCall(baseUrl, 'page.wait_for', { avatar_id: av27Id, selector: '#btn-run', timeout_ms: 6000 });

        // 2) page.state on /rich -> http_status === 200
        const st200 = await pumenCall(baseUrl, 'page.state', { avatar_id: av27Id });
        assert(
          st200.ok &&
            st200.data &&
            st200.data.http_status === 200 &&
            String(st200.data.url || '').includes('/rich'),
          `page.state on /rich expected http_status=200, got: ${JSON.stringify(st200)}`
        );

        // 3) page.semantic_tree (max_bytes: 16384) -> [i ax1], interactive_count >= 3, backend_dom_node_id
        const fullTree = await pumenCall(baseUrl, 'page.semantic_tree', {
          avatar_id: av27Id,
          max_bytes: 16384,
          include_urls: true,
        });
        assert(
          fullTree.ok &&
            fullTree.data &&
            typeof fullTree.data.tree === 'string' &&
            fullTree.data.tree.includes('[i ax1]') &&
            fullTree.data.interactive_count >= 3 &&
            Array.isArray(fullTree.data.interactive_refs) &&
            fullTree.data.interactive_refs.some((r) => typeof r.backend_dom_node_id === 'number' && r.backend_dom_node_id > 0),
          `page.semantic_tree (16384) mismatch: ${JSON.stringify(fullTree)}`
        );

        // 4) page.semantic_tree (max_bytes: 512) -> truncated === true, dropped_nodes > 0, "more nodes truncated"
        const budgetTree = await pumenCall(baseUrl, 'page.semantic_tree', {
          avatar_id: av27Id,
          max_bytes: 512,
          include_urls: true,
        });
        assert(
          budgetTree.ok &&
            budgetTree.data &&
            budgetTree.data.truncated === true &&
            budgetTree.data.dropped_nodes > 0 &&
            typeof budgetTree.data.tree === 'string' &&
            budgetTree.data.tree.includes('more nodes truncated') &&
            budgetTree.data.byte_len <= 512,
          `page.semantic_tree (512 budget) mismatch: ${JSON.stringify(budgetTree)}`
        );

        // 5) page.markdown with prefer_content_negotiation: true -> source === "content_negotiation"
        const mdNeg = await pumenCall(baseUrl, 'page.markdown', {
          avatar_id: av27Id,
          prefer_content_negotiation: true,
        });
        assert(
          mdNeg.ok &&
            mdNeg.data &&
            mdNeg.data.source === 'content_negotiation' &&
            typeof mdNeg.data.markdown === 'string' &&
            mdNeg.data.markdown.includes('Negotiated Rich Markdown 27'),
          `page.markdown content negotiation failed: ${JSON.stringify(mdNeg)}`
        );

        // 6) Navigate to /missing (404 Not Found) -> page.state http_status === 404
        const missingUrl = `http://127.0.0.1:${port27}/missing`;
        const nav404 = await pumenCall(baseUrl, 'tab.navigate', { avatar_id: av27Id, url: missingUrl });
        assert(nav404.ok, `navigate /missing failed: ${JSON.stringify(nav404)}`);
        await pumenCall(baseUrl, 'page.wait_for', {
          avatar_id: av27Id,
          selector: 'h1',
          url_contains: '/missing',
          timeout_ms: 6000,
        });

        const st404 = await pumenCall(baseUrl, 'page.state', { avatar_id: av27Id });
        assert(
          st404.ok &&
            st404.data &&
            st404.data.http_status === 404 &&
            String(st404.data.url || '').includes('/missing'),
          `page.state on /missing expected http_status=404, got: ${JSON.stringify(st404)}`
        );

        return `state=200+404, ax_interactive=${fullTree.data.interactive_count}, budget_512_dropped=${budgetTree.data.dropped_nodes}, md_source=content_negotiation`;
      } finally {
        if (av27Id) {
          try { await pumenCall(baseUrl, 'avatar.stop', { avatar_id: av27Id }); } catch (_) {}
        }
        await new Promise((resolve) => srv27.close(resolve));
      }
    });

    await runCheck('28. EasyList Ad/Tracker Blocking (403 + @@ Exception) & Per-Host Rate Limiter Timing', async () => {
      const srv28 = http.createServer((req, res) => {
        const reqPath = (req.url || '/').split('?')[0];
        if (reqPath === '/ad-track.js') {
          res.writeHead(200, { 'Content-Type': 'application/javascript; charset=utf-8' });
          res.end('window.__avkAdTrack = true;');
          return;
        }
        if (reqPath === '/ad-allow.js') {
          res.writeHead(200, { 'Content-Type': 'application/javascript; charset=utf-8' });
          res.end('window.__avkAdAllow = true;');
          return;
        }
        if (reqPath === '/rate-ping') {
          res.writeHead(200, { 'Content-Type': 'text/plain; charset=utf-8' });
          res.end('RATE_PING_28_OK');
          return;
        }
        res.writeHead(404, { 'Content-Type': 'text/plain; charset=utf-8' });
        res.end('not found');
      });
      await new Promise((resolve) => srv28.listen(0, '127.0.0.1', resolve));
      const { port: port28 } = srv28.address();

      let av28Id = null;
      try {
        const created = await pumenCall(baseUrl, 'preset.create', {
          name: 'E2E-Check28-EasyListRateLimit',
          preset: 'headless',
        });
        assert(created.ok && created.data && created.data.id, `create check28 avatar failed: ${JSON.stringify(created)}`);
        const prof = created.data;
        av28Id = prof.id;
        prof.network.use_local_proxy = true;
        const saved = await pumenCall(baseUrl, 'avatar.upsert', { profile: prof });
        assert(saved.ok, `upsert check28 failed: ${JSON.stringify(saved)}`);

        const launched = await pumenCall(baseUrl, 'avatar.launch', { avatar_id: av28Id });
        assert(
          launched.ok && launched.data && launched.data.running && launched.data.local_proxy_port > 0,
          `launch check28 failed: ${JSON.stringify(launched)}`
        );
        const proxyPort = launched.data.local_proxy_port;

        // 1) EasyList block + @@ exception rule
        const elSet = await pumenCall(baseUrl, 'proxy.set_easylist', {
          avatar_id: av28Id,
          enabled: true,
          rules: ['/ad-track.js', '/ad-allow.js', '@@/ad-allow.js'],
          use_builtin_trackers: false,
        });
        assert(elSet.ok, `proxy.set_easylist failed: ${JSON.stringify(elSet)}`);

        const blockedRes = await httpViaProxy(proxyPort, `http://127.0.0.1:${port28}/ad-track.js`);
        assert(
          blockedRes.status === 403 &&
            String(blockedRes.headers['x-avalokite-block'] || '').toLowerCase() === 'easylist',
          `expected 403 X-Avalokite-Block: easylist for /ad-track.js, got status=${blockedRes.status} headers=${JSON.stringify(blockedRes.headers)} body=${blockedRes.body}`
        );

        const allowedRes = await httpViaProxy(proxyPort, `http://127.0.0.1:${port28}/ad-allow.js`);
        assert(
          allowedRes.status === 200 && allowedRes.body.includes('__avkAdAllow'),
          `expected 200 for @@ exception /ad-allow.js, got status=${allowedRes.status} body=${allowedRes.body}`
        );

        // 2) Per-host rate limiter timing (250ms spacing, burst=1 -> 3 sequential requests >= 420ms)
        const rlSet = await pumenCall(baseUrl, 'proxy.set_rate_limit', {
          avatar_id: av28Id,
          host_rate_limit_ms: 250,
          host_rate_limit_burst: 1,
        });
        assert(rlSet.ok, `proxy.set_rate_limit failed: ${JSON.stringify(rlSet)}`);

        const tStart = Date.now();
        for (let i = 1; i <= 3; i++) {
          const pingRes = await httpViaProxy(proxyPort, `http://127.0.0.1:${port28}/rate-ping?seq=${i}`);
          assert(
            pingRes.status === 200 && pingRes.body.includes('RATE_PING_28_OK'),
            `rate-ping #${i} failed: status=${pingRes.status} body=${pingRes.body}`
          );
        }
        const elapsedMs = Date.now() - tStart;
        assert(
          elapsedMs >= 420,
          `expected 3 sequential rate-limited requests to take >= 420ms, took ${elapsedMs}ms`
        );

        return `easylist=403(block)+200(exception), rate_limit_3req=${elapsedMs}ms(proxy=${proxyPort})`;
      } finally {
        if (av28Id) {
          try { await pumenCall(baseUrl, 'avatar.stop', { avatar_id: av28Id }); } catch (_) {}
        }
        await new Promise((resolve) => srv28.close(resolve));
      }
    });

    await runCheck('29. avk-mcp --http Multi-Agent Mcp-Session-Id Sharing + Isolation + structuredContent.page_state (108 Tools)', async () => {
      const srv29 = http.createServer((req, res) => {
        const reqPath = (req.url || '/').split('?')[0];
        if (reqPath === '/ok29') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
          res.end('<!doctype html><html><head><title>AVK MCP Session 29</title></head><body><h1>AVK_MCP_29_OK</h1></body></html>');
          return;
        }
        res.writeHead(404, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
        res.end('<!doctype html><html><head><title>AVK MCP 404 Page</title></head><body><h1>404 Missing 29</h1></body></html>');
      });
      await new Promise((resolve) => srv29.listen(0, '127.0.0.1', resolve));
      const { port: port29 } = srv29.address();

      const mcpPort = await getFreePort();
      const mcpBase = `http://127.0.0.1:${mcpPort}`;
      let mcpProc = null;
      let av29Id = null;

      async function mcpHttpRpc(payload, sessionId = null) {
        const headers = { 'Content-Type': 'application/json' };
        if (sessionId) headers['Mcp-Session-Id'] = sessionId;
        const resp = await fetch(`${mcpBase}/mcp`, {
          method: 'POST',
          headers,
          body: JSON.stringify(payload),
        });
        const json = await resp.json();
        return {
          status: resp.status,
          sessionId: resp.headers.get('mcp-session-id'),
          json,
        };
      }

      try {
        mcpProc = spawn(mcpExe, ['--http', String(mcpPort), '--tier', 'manage', '--pumen-url', baseUrl], {
          cwd: ROOT,
          stdio: ['ignore', 'pipe', 'pipe'],
        });

        // Wait for avk-mcp --http /health
        let mcpReady = false;
        const deadline = Date.now() + 10000;
        while (Date.now() < deadline) {
          try {
            const hr = await fetch(`${mcpBase}/health`);
            if (hr.ok) {
              mcpReady = true;
              break;
            }
          } catch (_) {}
          await new Promise((r) => setTimeout(r, 120));
        }
        assert(mcpReady, `avk-mcp --http on ${mcpBase} did not become ready`);

        // 1) initialize -> capture Mcp-Session-Id response header
        const initRes = await mcpHttpRpc({
          jsonrpc: '2.0',
          id: 1,
          method: 'initialize',
          params: {
            protocolVersion: '2024-11-05',
            clientInfo: { name: 'e2e-check29', version: '0.0.2' },
            capabilities: {},
          },
        });
        assert(
          initRes.status === 200 && initRes.json.result && typeof initRes.sessionId === 'string' && initRes.sessionId.length >= 8,
          `initialize missing Mcp-Session-Id header: ${JSON.stringify(initRes)}`
        );
        const sharedSessionId = initRes.sessionId;

        // 2) tools/list -> 108 tools, all carrying annotations
        const listRes = await mcpHttpRpc(
          { jsonrpc: '2.0', id: 2, method: 'tools/list', params: {} },
          sharedSessionId
        );
        const tools = listRes.json?.result?.tools;
        assert(
          listRes.status === 200 && Array.isArray(tools) && tools.length === 108,
          `expected 108 MCP HTTP tools, got ${Array.isArray(tools) ? tools.length : JSON.stringify(listRes)}`
        );
        assert(
          tools.every(
            (t) =>
              t.annotations &&
              typeof t.annotations.readOnlyHint === 'boolean' &&
              typeof t.annotations.destructiveHint === 'boolean' &&
              typeof t.annotations.idempotentHint === 'boolean' &&
              typeof t.annotations.openWorldHint === 'boolean'
          ),
          'every MCP tool in tools/list must carry standard annotations'
        );

        // 3) Agent A (with Mcp-Session-Id) creates + launches headless Chromium + navigates to /ok29
        const createCall = await mcpHttpRpc(
          {
            jsonrpc: '2.0',
            id: 3,
            method: 'tools/call',
            params: {
              name: 'avk_avatar_create_preset',
              arguments: { name: 'E2E-Check29-McpSession', preset: 'headless' },
            },
          },
          sharedSessionId
        );
        assert(
          createCall.status === 200 && createCall.json.result && createCall.json.result.isError === false,
          `Agent A avk_avatar_create_preset failed: ${JSON.stringify(createCall)}`
        );
        const createdProfile = JSON.parse(createCall.json.result.content[0].text);
        av29Id = createdProfile.id;
        assert(typeof av29Id === 'string' && av29Id.length > 0, `Agent A missing avatar id: ${JSON.stringify(createdProfile)}`);

        const launchCall = await mcpHttpRpc(
          {
            jsonrpc: '2.0',
            id: 4,
            method: 'tools/call',
            params: { name: 'avk_avatar_launch', arguments: { id: av29Id } },
          },
          sharedSessionId
        );
        assert(
          launchCall.status === 200 && launchCall.json.result && launchCall.json.result.isError === false,
          `Agent A avk_avatar_launch failed: ${JSON.stringify(launchCall)}`
        );

        const okUrl29 = `http://127.0.0.1:${port29}/ok29`;
        const navCall = await mcpHttpRpc(
          {
            jsonrpc: '2.0',
            id: 5,
            method: 'tools/call',
            params: { name: 'avk_tab_navigate', arguments: { id: av29Id, url: okUrl29 } },
          },
          sharedSessionId
        );
        assert(
          navCall.status === 200 && navCall.json.result && navCall.json.result.isError === false,
          `Agent A avk_tab_navigate failed: ${JSON.stringify(navCall)}`
        );
        await pumenCall(baseUrl, 'page.wait_for', {
          avatar_id: av29Id,
          selector: 'h1',
          url_contains: '/ok29',
          timeout_ms: 6000,
        });

        // 4) Agent B (sharing SAME Mcp-Session-Id) calls avk_page_state WITHOUT avatar_id -> auto-inherits + structuredContent.page_state
        const agentBState = await mcpHttpRpc(
          {
            jsonrpc: '2.0',
            id: 6,
            method: 'tools/call',
            params: { name: 'avk_page_state', arguments: {} },
          },
          sharedSessionId
        );
        const bPageState = agentBState.json?.result?.structuredContent?.page_state;
        assert(
          agentBState.status === 200 &&
            agentBState.json.result &&
            agentBState.json.result.isError === false &&
            bPageState &&
            bPageState.http_status === 200 &&
            String(bPageState.url || '').includes('/ok29'),
          `Agent B shared-session avk_page_state failed: ${JSON.stringify(agentBState)}`
        );

        // 5) Agent C (OMITTING Mcp-Session-Id) calls avk_page_state WITHOUT avatar_id -> strict isolation (isError === true)
        const agentCState = await mcpHttpRpc(
          {
            jsonrpc: '2.0',
            id: 7,
            method: 'tools/call',
            params: { name: 'avk_page_state', arguments: {} },
          },
          null
        );
        const agentCText = JSON.stringify(agentCState.json);
        assert(
          agentCState.status === 200 &&
            agentCState.json.result &&
            agentCState.json.result.isError === true &&
            !agentCText.includes('/ok29') &&
            !agentCText.includes('AVK MCP Session 29'),
          `Agent C without Mcp-Session-Id must be strictly isolated (isError=true), got: ${JSON.stringify(agentCState)}`
        );

        // 6) avk_fast_fetch on 404 URL -> structuredContent.page_state.http_status === 404
        const fast404Call = await mcpHttpRpc(
          {
            jsonrpc: '2.0',
            id: 8,
            method: 'tools/call',
            params: {
              name: 'avk_fast_fetch',
              arguments: {
                url: `http://127.0.0.1:${port29}/missing29`,
                block_private_networks: false,
              },
            },
          },
          sharedSessionId
        );
        const fast404Ps = fast404Call.json?.result?.structuredContent?.page_state;
        assert(
          fast404Call.status === 200 &&
            fast404Call.json.result &&
            fast404Call.json.result.isError === false &&
            fast404Ps &&
            fast404Ps.http_status === 404,
          `avk_fast_fetch 404 structuredContent.page_state mismatch: ${JSON.stringify(fast404Call)}`
        );

        // 7) DELETE /mcp with Mcp-Session-Id -> 200 cleanup
        const delResp = await fetch(`${mcpBase}/mcp`, {
          method: 'DELETE',
          headers: { 'Mcp-Session-Id': sharedSessionId },
        });
        const delJson = await delResp.json();
        assert(
          delResp.status === 200 && delJson && delJson.ok === true && delJson.removed === true,
          `DELETE /mcp session cleanup failed: status=${delResp.status} body=${JSON.stringify(delJson)}`
        );

        return `tools=108, session_share=ok(200), session_isolation=ok(isError), fast_404=ok(404), delete_session=200`;
      } finally {
        if (av29Id) {
          try { await pumenCall(baseUrl, 'avatar.stop', { avatar_id: av29Id }); } catch (_) {}
        }
        if (mcpProc) {
          try { mcpProc.kill(); } catch (_) {}
        }
        await new Promise((resolve) => srv29.close(resolve));
      }
    });
  } finally {
    try {
      await pumenCall(baseUrl, 'avatar.stop_all');
    } catch (_) {}
    daemon.kill();
    try {
      spawnSync('py', ['-3.11', '-c', 'from send2trash import send2trash; import sys; send2trash(sys.argv[1])', tmpRoot]);
    } catch (_) {}
  }

  const failed = results.filter((r) => r.status === 'FAIL').length;
  console.log(`\n=== E2E Summary: ${results.length - failed}/${results.length} PASS, ${failed} FAIL ===`);
  if (failed > 0) process.exit(1);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
