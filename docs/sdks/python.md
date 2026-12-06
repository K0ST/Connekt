# Python SDK (`connekt`)

Use **Python 3.9+** to control an existing Hub or spawn a managed Sidecar Hub from scripts and QA rigs. The package uses only the Python standard library.

## Install from this checkout

::: info Version notice
The published PyPI `0.1.0` package predates `send_to`, `request_to`, `broadcast`, and `app_id` isolation. Install from the same checkout as your Hub.
:::

```bash
cd /path/to/Connekt
cargo build --manifest-path server/Cargo.toml -p connekt-hub
export CONNEKT_HUB="$PWD/server/target/debug/connekt-hub"

cd /path/to/your-app
python3 -m venv .venv
source .venv/bin/activate
python -m pip install /path/to/Connekt/clients/python
```

If you already have a matching Hub binary, skip the Cargo command and point `CONNEKT_HUB` to it. If your project already has an active virtual environment, skip creating a new one.

## Choose which Hub to connect to

| Mode | When to use it | Default address & reachability |
| :--- | :--- | :--- |
| **Connect to an already-running Hub (`ConnektClient`)** | You started `make server` and already have `/m` tabs or USB/Wi-Fi phones connected to it. | `http://127.0.0.1:9527` (shared with `/`, `/m`, and LAN device `/ws`). |
| **Spawn a managed Sidecar (`spawn_daemon`)** | Your test harness or desktop script owns its own isolated Hub lifecycle. | Defaults to **`127.0.0.1:0`** (loopback ephemeral port). Existing `/m` tabs on `:9527` do **not** migrate, and phones on Wi-Fi cannot connect to `127.0.0.1` unless you pass `listen="0.0.0.0:<port>"`. |

## Channel methods & timeout units

| Operation | Channel method | Result |
| :--- | :--- | :--- |
| Send to one peer or a list of `peer_id`s | `send_to(to, data)` | Hub queue acceptance count (`int`) |
| Send to everyone | `broadcast(data)` | Hub queue acceptance count (`int`) |
| Ask one peer for a reply | `request_to(to, data="", timeout_ms=None)` | `Payload` (`.text`, `.bytes`, `.json()`) |
| Open a binary stream | `open_stream(to, meta=None)` | `OutboundStream` (supports `with`) |

**Timeout units (seconds vs. milliseconds):**

| Parameter | Unit | Default |
| :--- | :--- | :--- |
| `ConnektClient(..., default_timeout=5.0)` | **Seconds (`float`)** | `5.0` |
| `client.connect(timeout=5.0)` | **Seconds (`float`)** | `5.0` |
| `spawn_daemon(..., startup_timeout=10.0)` | **Seconds (`float`)** | `10.0` |
| `channel.request_to(..., timeout_ms=3000)` | **Milliseconds (`int`)** | `None` (uses `default_timeout`) |

## 1. Connect to an already-running Hub

Use this first when `make server` is running on `http://127.0.0.1:9527`. Filter peers by `if p.transports` so temporarily reconnecting peers (`transports == []`) are clearly distinguished from online peers.

```python
import os
from connekt import ConnektClient

with ConnektClient(
    "http://127.0.0.1:9527",
    token=os.environ.get("CONNEKT_AUTH_TOKEN"),  # optional for --auth-token / --lan-control
    # app_id="demo",  # required for a named Hub (--app-id demo)
) as client:
    health = client.health()
    print("Online:", health["online_peers"], "Reconnecting:", health["reconnecting_peers"])

    peers = client.refresh_peers()
    online = [p for p in peers if p.transports]
    reconnecting = [p for p in peers if not p.transports]
    print("Ready peer IDs:", [p.peer_id for p in online])
    print("Waiting to reconnect:", [p.peer_id for p in reconnecting])

    if online:
        reply = client.channel("echo").request_to(online[0].peer_id, "ping", timeout_ms=3000)
        print("Reply:", reply.text)
```

When `token` is provided, `ConnektClient` automatically sends `Authorization: Bearer <token>` on REST requests and both `Authorization` and `?token=` on `/api/v1/control`.

## 2. Spawn a managed Sidecar Hub (`spawn_daemon`)

### Smoke test without a phone

Run this in the same shell. The Hub binds an ephemeral loopback port (`127.0.0.1:0`) and stops cleanly when exiting the `with` block:

```python
import os
from connekt import spawn_daemon

with spawn_daemon(
    binary_path=os.environ["CONNEKT_HUB"],
    no_adb=True, no_usbmux=True, no_udp_discovery=True, no_bonjour=True,
) as daemon:
    print(daemon.client.health()["status"])  # ok
    print(daemon.client.refresh_peers())     # []
```

### Send messages, requests, and files to connected devices

Connect a device to this sidecar (via USB, or by passing `listen="0.0.0.0:<port>"` for LAN Wi-Fi) that handles `echo` requests and `files` streams, and confirms receipts on `file_receipt`.

::: tip Channel names & stopping the sidecar
`"files"` is a custom channel name (the built-in Web Demo uses `"file_drop"`, and the PC Web Debugger `/` only registers `"file_drop"` while **Apps → File Drop** is open). Wait for the receiver's confirmation receipt before leaving the `with spawn_daemon(...)` block so the Hub does not shut down while the receiver is still reading.
:::

```python
import os
import threading
import time
from connekt import spawn_daemon

receipt_ready = threading.Event()

with spawn_daemon(binary_path=os.environ["CONNEKT_HUB"]) as daemon:
    client = daemon.client

    msg_sub = client.channel("file_receipt").on_message(
        lambda m: (print("Receipt:", m.src, m.text), receipt_ready.set())
    )

    def handle_inbound_file(stream):
        if stream.meta.get("mime") == "video/mp4":
            stream.reject("video/mp4 rejected")
            return
        for chunk in stream:
            print("Received bytes:", len(chunk))

    stream_sub = client.channel("files").on_stream(handle_inbound_file)

    deadline = time.monotonic() + 30
    while not (peers := [p for p in client.peers if p.transports]):
        if time.monotonic() >= deadline:
            raise SystemExit("No connected peer")
        time.sleep(0.25)

    targets = [p.peer_id for p in peers[:2]]
    resp = client.channel("echo").request_to(targets[0], "hello", timeout_ms=3000)
    print("Echo:", resp.text)

    client.channel("notice").send_to(targets, "group-sync")
    client.channel("notice").broadcast("reload")

    with client.channel("files").open_stream(targets[0], {"name": "note.txt", "mime": "text/plain"}) as s:
        s.write(b"Hello from Python")

    # Wait for the receiver's confirmation before shutting down the sidecar.
    receipt_ready.wait(timeout=5.0)

    msg_sub.cancel()
    stream_sub.cancel()
```

### Headless Sidecar flags

```python
from connekt import spawn_daemon

with spawn_daemon(
    binary_path="./connekt-hub-headless",
    listen="127.0.0.1:0",
    no_adb=True,
    no_usbmux=True,
    no_udp_discovery=True,
    no_bonjour=True,
    token=None,   # optional: forwards --auth-token and attaches to daemon.client
    app_id=None,  # optional: forwards --app-id for product isolation
) as daemon:
    ...
```

## Concurrency, stream isolation & lifecycle guarantees

- **Short callbacks**: Message and peer-change callbacks run on the Control WebSocket reader thread. Offload slow work to a worker thread so other events keep flowing.
- **Stream write ordering & `close()`**: Writes on one stream run one at a time. Unlike mobile/JS non-blocking `close()`, Python's `OutboundStream.close()` acquires the write lock to wait for any active write before sending EOF. Closing still does **not** prove the receiver saved the file; use an application-level receipt. `try_write()` returns `False` without sending any chunks if the stream is closed or another writer is active.
- **Transport failures mid-stream**: A send error aborts the stream and raises `ConnektError("STREAM_CANCELLED")`. Discard any partial copy on the receiver and start a new stream.
- **Reconnects & 32 MiB envelope**: Reconnecting ends open streams, and request handlers can only reply on the connection that received the request. Individual WebSocket messages are capped at 32 MiB across fragments; streams transfer larger files across multiple chunks.
- **Per-stream isolation**: Inbound streams have bounded queues (`16 MiB` / `256` chunks). A slow reader fails with `STREAM_CANCELLED` and notifies upstream without blocking RPCs or sibling streams. Read each stream with one active iterator (`INVALID_REQUEST` on a second iterator).
- **Cancellation & callback fault isolation**: `client.close()` wakes blocked stream readers and cancels a pending `connect()` with `ConnektError("CLOSED", ...)` (an in-flight DNS lookup or TCP dial may finish first). Exceptions raised inside user listeners are caught and logged per listener without tearing down the control loop.
