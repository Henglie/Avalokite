# @avalokite/sdk

Zero-dependency JavaScript / TypeScript SDK for the **Avalokite (观世音) v0.0.2** multi-avatar browser hypervisor loopback Pumen HTTP command bus (`http://127.0.0.1:17890/pumen`).

- License: `Apache-2.0`
- Runtime: Node.js >= 18 (uses built-in `fetch`, zero external dependencies)

## Quick Start

Start the loopback Pumen daemon first:

```bash
avk daemon --port 17890
```

Then drive avatars from Node.js:

```js
import { AvalokiteClient } from '@avalokite/sdk';

const avk = new AvalokiteClient({ baseUrl: 'http://127.0.0.1:17890' });

const info = await avk.ping();
console.log(info.app, info.version);

const avatar = await avk.presetCreate('Agent-01', 'agent_headed');
const state = await avk.avatarLaunch(avatar.id);
await avk.tabOpen(avatar.id, 'https://example.com');
const shot = await avk.screenshot(avatar.id, { format: 'png' });
console.log('Screenshot base64 length:', shot.base64.length);

await avk.avatarStop(avatar.id);
```

## Connecting Playwright over CDP

```js
import { chromium } from 'playwright-core';
import { AvalokiteClient } from '@avalokite/sdk';

const avk = new AvalokiteClient();
const endpoint = await avk.cdpEndpoint(avatarId);
const browser = await chromium.connectOverCDP(endpoint);
```

## Running Tests

Stub suite (spins up an ephemeral loopback mock server):

```bash
node test.mjs
```

Live suite against a running `avk daemon`:

```bash
AVK_LIVE_URL=http://127.0.0.1:17890 node test.mjs
```
