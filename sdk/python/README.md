# avalokite (Python SDK)

Zero-dependency Python SDK for the **Avalokite (观世音) v0.0.2** multi-avatar browser hypervisor loopback Pumen HTTP command bus (`http://127.0.0.1:17890/pumen`).

- License: `Apache-2.0`
- Runtime: Python >= 3.10 (stdlib `urllib.request`, `json`, `dataclasses` only)

## Quick Start

Start the loopback Pumen daemon first:

```bash
avk daemon --port 17890
```

Then drive avatars from Python:

```python
from avalokite import AvalokiteClient

avk = AvalokiteClient("http://127.0.0.1:17890")
print(avk.ping())

avatar = avk.preset_create("Agent-01", "agent_headed")
avk.avatar_launch(avatar["id"])
avk.tab_open(avatar["id"], "https://example.com")
shot = avk.screenshot(avatar["id"])
print("Screenshot base64 length:", len(shot["base64"]))

avk.avatar_stop(avatar["id"])
```

## Connecting Playwright over CDP

```python
from playwright.sync_api import sync_playwright
from avalokite import AvalokiteClient

avk = AvalokiteClient()
endpoint = avk.cdp_endpoint(avatar_id)

with sync_playwright() as p:
    browser = p.chromium.connect_over_cdp(endpoint)
    page = browser.contexts[0].pages[0]
    print(page.title())
```

## Running Tests

Stub suite (spins up an ephemeral local `http.server`):

```bash
py -3.11 test_sdk.py
```

Live suite against a running `avk daemon`:

```bash
AVK_LIVE_URL=http://127.0.0.1:17890 py -3.11 test_sdk.py
```
