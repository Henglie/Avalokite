# Avalokite (观世音)

One core, a thousand avatars. An open-source Browser Hypervisor.

> Sitting between heavy VM/Docker sandboxes and rigid script runners: a Playwright kernel factory + full local/portable/domestic browser takeover + componentized state editing & deconstruction + geek debugging + AI-Agent open interfaces.

[![License](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%2B%20x64-lightgrey)](#)
[![Stack](https://img.shields.io/badge/stack-Rust%20%2B%20Tauri%20v2-orange)](#)
[![Version](https://img.shields.io/badge/version-0.0.2--beta-green)](CHANGELOG.md)
[![Status](https://img.shields.io/badge/status-half--finished%20%C2%B7%20developed%20at%20whim-orange)](#)

> **Status: half-finished · developed at whim.** The 0.0.2 beta is still evolving; features, interfaces and behavior may change whenever time and interest allow. Feedback is welcome, but no fixed schedule is promised.

[中文](README.md) · English

---

## North Star

**Become the strongest open-source Browser Hypervisor.**

No black-box anti-detect fingerprint browsers, and no heavy virtual machines: at the browser semantic layer, make isolation, takeover, editing, deconstruction, freezing and automation the freest, most honest and most composable in the open-source world. An avatar can be a real browser, a Playwright kernel, or any local client; users always keep control of — and visibility into — their own browsers.

---

## Overview

**Avalokite** is an open-source, strictly local, zero-telemetry **Browser Hypervisor**. Instead of heavy hardware virtualization or closed-source anti-detect black boxes, it operates at the browser semantic layer:

- **Desktop Users**: Manage isolated multi-instance browser profiles through a clean frameless Material 3 GUI; universally discover & take over ANY system-installed, domestic, dual-core, portable, single-kernel, or Electron/CEF browser (Chrome / Edge / Firefox / Brave / Vivaldi / Opera / 360SE / 360Chrome / QQBrowser / Sogou / UC / 2345 / Liebao / custom `.exe`) with 17 built-in + custom persisted recipes, static & live engine probing, 4 mobile UA presets, and a universal **Protocol & Link Dispatcher** with cold-start launch and auto-foreground chooser modal.
- **Developers & Geeks**: Edit cookies (Netscape roundtrip), bookmarks (CRUD/merge/HTML), read-only history, extensions (`.crx`/`.zip` install with CRX3 canonical 32-char ID verification), offline Chromium `Preferences`, physical profile slice transplants, granular browsing data clearing, live `CacheStorage` replacement & `IndexedDB`, HAR 1.2 & PDF export; apply 11 Component Library templates; per-avatar loopback micro-proxy + live-reloading HTTPS+HTTP CDP `Fetch` with virtual `/etc/hosts`, host blocklists, pure-Rust EasyList ad/tracker filtering (with `@@` exceptions), per-host token-bucket rate limiting, resource-type blocking, post-DNS SSRF private-CIDR guard, and full/partial body rewriting; native geckodriver-free **W3C WebDriver BiDi** deep control & semantic snapshots for Firefox/Gecko; single-port loopback CDP/BiDi gateway (CSWSH Origin guard, 30s heartbeat, idle auto-reap), pure-Rust zero-render **Fast Fetch** (`fast.fetch` HTTP/HTTPS+gzip+CookieJar+SSRF), deterministic clock/RNG freeze (`window.__avkPump`), forensic read-only site mirror (SHA-256 + magic-byte audit), 64x40 visual pixel diff, zero-dep Shadow-DOM in-page DevTools overlay (even on CDP-less Gecko/WebKit), zero-injection control-window capture protection (`SetWindowDisplayAffinity`), offline `avk doctor`, 1-click Identity Self-Check, semantic hot freeze/thaw & diff, Job memory quotas, live process tree telemetry, and Anti-Cheat-guarded memory search & string extraction.
- **AI Agents & Automation**: First-class CLI (`avk`), **108-tool** MCP Server (`avk-mcp` over stdio and local HTTP with 3 permission tiers, `Mcp-Session-Id` multi-agent session sharing/isolation, `structuredContent.page_state` HTTP status reporting, `--tools` subset filtering, standard `annotations`, and `$AVK_*` placeholder resolution covering **155 Pumen commands**), single-port loopback CDP/BiDi gateway, CDP `Accessibility.getFullAXTree` budgeted SemanticTree (`[i axN]` + `[+N more]`), structured DOM ref snapshots, 15-action smooth/paced input & cross-iframe actionability auto-wait, clean-room Markdown content negotiation + clutter pruning & structured data extraction (JSON-LD/OG/Meta/RFC 8288 `Link:`), zero-render `fast.fetch`, smart waits (`settled`/`networkidle`/`wait_script`), WebMCP bridge, action recording with `$AVK_*` secret scrubbing & zero-token deterministic replay, batch clone/launch/stop, ephemeral auto-recycle avatars, zero-dependency JS & Python SDKs, and 4 official presets.

---

## Key Capabilities

1. **7-Component Avatar Graph (Compose & Deconstruct)**: Kernel + Home (physical data dir) + Network (proxy / seclusion / rewrite rules) + Identity (UA + synchronized Client Hints / timezone / locale / JS font allowlist / hardware & WebGL) + Extensions & Scripts + Window/Resources + Access (CDP / MCP / SDK). Transplant components across avatars or export/import encrypted `.avpack` archives.
2. **Four Official Maintained Presets**:
   - **Headless**: `--headless=new`, minimal footprint, direct CDP/MCP.
   - **Agent Headed (Non-Stealing)**: Full headed rendering & screenshots, offscreen no-activate window, CDP `Input.*` click/type dispatch that never steals the user's physical mouse or keyboard focus.
   - **Bare Chromium**: Minimal modern Chromium with telemetry, sync, and background updaters disabled.
   - **Game & WASM Optimized**: Hardware GPU/ANGLE/D3D11, WebGL2/WebGPU, WASM SIMD, and disabled background tab throttling.
3. **Takeover Adapter Recipes & Protocol Dispatcher**: Auto-discovers Playwright kernels and installed Windows browsers; ships extensible recipes (Chrome, Edge, Portable Chromium, Electron/CEF, Gecko, WebKit) and a URL/protocol router.
4. **Honest Multi-Kernel Capability Matrix**: Chromium provides full CDP/extension/snapshot support; Gecko (Firefox) uses `-profile` + `user.js` plus native **W3C WebDriver BiDi** (zero geckodriver) for tabs, cookies, preload scripts, JS eval, screenshots, Markdown/structured extraction, and semantic snapshots; Electron and dual-core recipes use directory+env isolation plus a local micro-proxy when CDP is stripped; Windows Playwright WebKit provides lightweight isolated testing with micro-proxy DevTools overlay fallback.

---

## Build from Source

Requires Rust (1.85+, MSVC toolchain) on Windows 10/11 x64 (uses pre-installed WebView2 Runtime):

```powershell
cargo test --workspace
cargo build --release --workspace
```

Outputs in `target\release\`:
- `avalokite.exe` — Tauri v2 desktop application (self-implemented Material 3 UI, Yangliu-Qing default seed, system light/dark sync, 8-language i18n framework)
- `avk.exe` — Full CLI & protocol dispatcher
- `avk-mcp.exe` — MCP JSON-RPC 2.0 server (`--stdio` or `--http <port>`, `--tier readonly|manage|admin`)

Optional Playwright kernels (`kernels/`, excluded from Git):
```powershell
$env:PLAYWRIGHT_BROWSERS_PATH = "$PWD\kernels"
npx playwright install chromium firefox webkit
```

See [sdk/js/README.md](sdk/js/README.md) and [sdk/python/README.md](sdk/python/README.md) for SDK usage.

---

## Known Ceilings (Honest Disclosure)

- **Not a black-box anti-detect browser**: No built-in anti-fraud fingerprint databases; network-stack TLS/JA3 and HTTP/2 signatures cannot be forged without modifying the browser binary.
- **Chrome 127+ ABE & Chrome 151+ ACG**: Cross-machine cookie portability uses runtime CDP export/import (immune to App-Bound Encryption); font allowlisting operates at the JS/CDP layer because Chrome 151+ ACG blocks C++ DirectWrite hooking.
- **Safety Boundaries**: All loopback APIs bind strictly to `127.0.0.1`; deletions go to the Windows Recycle Bin; process cleanup uses Job Objects / PIDs only; geek memory/module inspection enforces a managed-tree & Anti-Cheat blocklist guard.

---

## Latest Changes (v0.0.2)

See [CHANGELOG.md](CHANGELOG.md) for full history.

- Added: Rust + Tauri v2 universal Browser Hypervisor architecture with 7-component avatar graph, 11 Component Library templates, offline `Preferences` surgery & physical home slice deconstruction/transplant, 4 official presets, Windows Registry universal browser discovery + 18 universal/mainstream/domestic recipes + static & isolated live binary probing + custom persisted recipes, 1-click Playwright installer, cold-start & auto-foreground protocol/link dispatcher, CRX2/CRX3 (canonical ID verified)/ZIP extension install & granular data clearing, live `CacheStorage` replacement & `IndexedDB`, HAR 1.2 & PDF export, live-reloading HTTPS+HTTP CDP `Fetch` (with resource-type blocking) + per-avatar virtual `/etc/hosts`/blocklist/EasyList ad-tracker filter/per-host rate limiter/post-DNS SSRF guard micro-proxy, native geckodriver-free W3C WebDriver BiDi deep control & semantic snapshots for Firefox/Gecko, pure-Rust zero-render Fast Fetch (`fast.fetch` HTTP/HTTPS+gzip+CookieJar+content negotiation+RFC 8288 `Link:`), CDP `Accessibility.getFullAXTree` budgeted SemanticTree & `PageState`, single-port loopback CDP/BiDi gateway (CSWSH guard + 30s heartbeat + idle auto-reap), 15-action smooth input & cross-iframe actionability auto-wait, clean-room Markdown/structured-data extraction, smart waits & WebMCP, action recorder with `$AVK_*` scrubbing & deterministic replay, deterministic clock freeze, forensic read-only site mirror & 64x40 visual pixel diff, Shadow-DOM in-page DevTools overlay, zero-injection self-window capture protection, offline `avk doctor`, `avk` CLI, **108-tool** `avk-mcp` server (`Mcp-Session-Id` multi-agent sharing + `structuredContent.page_state` + `--tools` filter + standard `annotations`, **155 Pumen commands**), and zero-dep JS/Python SDKs.
- Added: Self-implemented Material 3 UI inside a unified frameless desktop window (`decorations: false` + Win11 DWM rounded corners + clean searchless draggable titlebar & controls + foreground bring-up + capture protection toggle, `168px` horizontal compact sidebar, unified M3 control borders, Yangliu-Qing default seed, 8-language framework with complete **856-key** `zh`/`en`).
- Changed: Replaced mandatory terminology obfuscation with user-readable settings while keeping core brand concepts.
- Verified: **166/166** workspace unit tests, 7-gate compliance audit, Playwright 4D interactive UI regression, **29/29** real-machine E2E suite (incl. real Firefox 153 BiDi and zero-browser Fast Fetch HTTPS/gzip/SSRF), and S1–S7 **7/7** original-prompt live acceptance passed.

---

## License

Licensed under the **Apache License 2.0**. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
