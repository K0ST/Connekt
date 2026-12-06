# `connekt` (Python SDK)

Zero-dependency **Python 3.9+** SDK (standard library only) for controlling a Connekt Hub or running a managed Sidecar.

```bash
pip install connekt
```

## Quick start

```python
from connekt import ConnektClient

with ConnektClient("http://127.0.0.1:9527") as client:
    peers = [p for p in client.refresh_peers() if p.transports]
    if not peers:
        raise SystemExit("Open http://127.0.0.1:9527/m first.")

    client.channel("notice").broadcast("reload")
    reply = client.channel("echo").request_to(peers[0].peer_id, "ping", timeout_ms=3000)
    print(reply.text)  # ping
```

*(Note: `default_timeout`, `connect(timeout=...)`, and `startup_timeout` are in **seconds**; `request_to(..., timeout_ms=...)` is in **milliseconds**.)*

## Documentation

See the [Python SDK Guide](../../docs/sdks/python.md) for `spawn_daemon`, binary file streams, threading, and cancellation details.
