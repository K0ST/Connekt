# Python SDK (`connekt`)

Zero-dependency **Python 3.9+** SDK (standard library only) for controlling a Hub or running a managed Sidecar.

```bash
pip install connekt
```

## Connect to a Hub vs. spawn a Sidecar

- **Already running `connekt-hub` (`:9527`)**: Use `ConnektClient("http://127.0.0.1:9527")`.
- **Managed Sidecar (`spawn_daemon`)**: Starts a separate Hub bound to **`127.0.0.1:0`** by default. Existing peers connected to `:9527` do not migrate, and Wi-Fi phones need `listen="0.0.0.0:<port>"`.

## 1. Connect to a running Hub

```python
import os
from connekt import ConnektClient

with ConnektClient(
    "http://127.0.0.1:9527",
    token=os.environ.get("CONNEKT_AUTH_TOKEN"),  # optional
    # app_id="demo",                             # for --app-id Hubs
) as client:
    online = [p for p in client.refresh_peers() if p.transports]
    if not online:
        raise SystemExit("No online peers")

    peer_id = online[0].peer_id
    print(client.channel("echo").request_to(peer_id, "ping", timeout_ms=3000).text)
    client.channel("notice").broadcast("reload")

    with client.channel("files").open_stream(peer_id, {"name": "note.txt"}) as out:
        out.write(b"Hello from Python")
```

## 2. Managed Sidecar (`spawn_daemon`)

```python
from connekt import spawn_daemon

with spawn_daemon(
    binary_path="./connekt-hub-headless",
    no_adb=True, no_usbmux=True, no_udp_discovery=True, no_bonjour=True,
) as daemon:
    print(daemon.client.health()["status"])  # ok
    print(daemon.client.refresh_peers())     # []
```

When transferring files through a sidecar, wait for the receiver's confirmation message before leaving the `with spawn_daemon(...)` block so the Hub does not shut down mid-transfer.

## Timeout units

| Parameter | Unit | Default |
| :--- | :--- | :--- |
| `ConnektClient(..., default_timeout=5.0)` | **Seconds (`float`)** | `5.0` |
| `client.connect(timeout=5.0)` | **Seconds (`float`)** | `5.0` |
| `spawn_daemon(..., startup_timeout=10.0)` | **Seconds (`float`)** | `10.0` |
| `channel.request_to(..., timeout_ms=3000)` | **Milliseconds (`int`)** | `None` (uses `default_timeout`) |

## Key rules

- **Callbacks**: Message/peer listeners run on the Control WS reader thread — offload blocking work to a worker thread. Listener exceptions are caught and logged per listener.
- **Streams**: Writes run one at a time. `close()` waits on the write lock before sending EOF (still use a receipt to confirm disk save). `try_write()` returns `False` without sending if busy. Read each `InboundStream` with one iterator (`16 MiB` / `256`-chunk cap; `STREAM_CANCELLED` on overflow).
- **Limits & cancellation**: Max single WS message is `32 MiB`; `client.close()` wakes blocked readers and cancels a pending `connect()` with `ConnektError("CLOSED", ...)`.
