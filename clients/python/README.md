# `connekt` Python Client SDK

Standard-library-only **Python 3.9+** SDK to control an existing Connekt Hub or spawn a managed Sidecar Hub from scripts and QA harnesses.

## Installation (current source checkout)

Published PyPI `0.1.0` predates `send_to`, `request_to`, `broadcast`, and `app_id`. Install from the same checkout as your Hub:

```bash
python3 -m venv .venv
source .venv/bin/activate
python -m pip install /path/to/Connekt/clients/python
```

## Minimal quick start

### Connect to an already-running Hub (`make server` on `:9527`)

```python
from connekt import ConnektClient

with ConnektClient("http://127.0.0.1:9527") as client:
    peer = next(
        (p for p in client.refresh_peers() if p.platform == "web" and p.transports),
        None,
    )
    if peer is None:
        raise SystemExit("Open http://127.0.0.1:9527/m first.")
    reply = client.channel("echo").request_to(peer.peer_id, "ping", timeout_ms=3000)
    print(reply.text)  # ping
```

### Managed Sidecar smoke test (`spawn_daemon`)

Set `CONNEKT_HUB` to your built `connekt-hub` executable (`spawn_daemon` binds `127.0.0.1:0` by default, separate from `make server`):

```python
import os
from connekt import spawn_daemon

with spawn_daemon(
    binary_path=os.environ["CONNEKT_HUB"],
    no_adb=True, no_usbmux=True, no_udp_discovery=True, no_bonjour=True,
) as daemon:
    print(daemon.client.health()["status"])  # ok
```

*(Note: `default_timeout`, `connect(timeout=...)`, and `startup_timeout` are in **seconds**; `request_to(..., timeout_ms=...)` is in **milliseconds**.)*

## Full documentation

See the [Python SDK Guide](../../docs/sdks/python.md) for streaming files with confirmation receipts, headless sidecar flags, threading, backpressure, and cancellation semantics, and [Unified API Contract](../../docs/api.md) for cross-platform methods.
