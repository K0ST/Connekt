# Python SDK (`connekt`)

Use Python 3.9+ to control an existing Hub or start one from your script. The client uses only the standard library.

## Install from this checkout

The PyPI release `0.1.0` predates these channel methods. Replace the example paths with your own. If you already have a matching Hub, skip the Cargo command and set `CONNEKT_HUB` to its executable path. If your project already has a virtual environment, activate it and skip creating a new one.

```bash
cd /path/to/Connekt
cargo build --manifest-path server/Cargo.toml -p connekt-hub
export CONNEKT_HUB="$PWD/server/target/debug/connekt-hub"

cd /path/to/your-app
python3 -m venv .venv
source .venv/bin/activate
python -m pip install /path/to/Connekt/clients/python
```

## Try a local Hub without a device

Run the following in the same shell. The Hub uses an available port and stops when the block ends.

```python
import os
from connekt import spawn_daemon

with spawn_daemon(
    binary_path=os.environ["CONNEKT_HUB"],
    no_adb=True, no_usbmux=True, no_udp_discovery=True, no_bonjour=True,
) as daemon:
    print(daemon.client.health()["status"])  # ok
    print(daemon.client.refresh_peers())  # []
```

## Choose a destination

| Operation | Channel method | Result |
| --- | --- | --- |
| Send to a peer or a list of peer IDs | `send_to(to, data)` | Delivery count |
| Send to everyone | `broadcast(data)` | Delivery count |
| Ask one peer for a reply | `request_to(to, data="", timeout_ms=None)` | `Payload` |
| Send a file or a sequence of chunks | `open_stream(to, meta=None)` | `OutboundStream` |

Use `Target.ALL` when the destination is selected at runtime. A request requires one peer ID. Its timeout is measured in milliseconds. Read the response with `.text`, `.bytes`, or `.json()`.

## Send to connected devices

Connect a device that handles `echo` requests and `files` streams. For a named Hub, use the same `app_id` on the Hub and its clients.

```python
import os
import time
from connekt import spawn_daemon

with spawn_daemon(binary_path=os.environ["CONNEKT_HUB"]) as daemon:
    client = daemon.client

    # 1. Subscribe to messages and inbound streams
    msg_sub = client.channel("network").on_message(
        lambda m: print("HTTP:", m.src, m.text)
    )

    def handle_file(stream):
        if stream.meta.get("mime") == "video/mp4":
            stream.reject("video/mp4 rejected")
            return
        for chunk in stream:
            print("Received bytes", len(chunk))

    stream_sub = client.channel("files").on_stream(handle_file)

    # 2. RPC, multicast send, and binary streaming
    deadline = time.monotonic() + 30
    while not (peers := [p for p in client.peers if p.transports]):
        if time.monotonic() >= deadline:
            raise SystemExit("No connected peer")
        time.sleep(0.25)
    targets = [p.peer_id for p in peers[:2]]

    resp = client.channel("echo").request_to(targets[0], "hello", timeout_ms=3000)
    print(resp.text)

    client.channel("notice").send_to(targets, "group-sync")
    client.channel("notice").broadcast("reload")

    with client.channel("files").open_stream(targets, {"mime": "text/plain"}) as s:
        s.write(b"Hello from Python")

    msg_sub.cancel()
    stream_sub.cancel()
```

## Connect to an Already-Running Hub

```python
from connekt import ConnektClient

# Pass `token=...` when connecting to a Hub started with `--auth-token` / `--lan-control`
with ConnektClient("http://127.0.0.1:9527", token=None) as client:
    print("Health:", client.health())
    for peer in client.refresh_peers():
        print(peer.peer_id, peer.platform, peer.active_transport)
```

You can also call `client.connect(timeout=5.0)` explicitly for a custom connect deadline. When `token` is provided, `ConnektClient` sends `Authorization: Bearer <token>` on all HTTP REST calls and both `Authorization: Bearer <token>` and `?token=<token>` on `/api/v1/control`.

## Concurrency, Stream Isolation & Lifecycle Guarantees

- Keep message and peer change callbacks short. They run on the thread that reads WebSocket events. Hand slow work to a worker so other events can be read promptly.
- Writes on the same stream finish one at a time. `close()` waits for an active write. `try_write()` returns `False` if the stream is closed or another writer is active. That call sends no chunks. If sending fails, the SDK aborts the stream and raises `ConnektError` with code `STREAM_CANCELLED`. The receiver may have a partial copy. Start a new stream to retry.
- Reconnecting ends open streams. Request handlers can only reply on the connection that received the request. The client applies stream registrations and cancellations made during the handshake before it reports success.
- The client limits each WebSocket message to 32 MiB across all fragments. A stream can carry larger files in separate messages.
- **Per-stream isolation**: A single slow or stalled `InboundStream` never blocks the shared reader thread, RPC responses, peer events, or sibling streams; inbound queues are bounded (`16 MiB` / `256` chunks) and fail overflowed streams cleanly while notifying upstream.
- Read each incoming stream with one active iterator. Starting a second one raises `INVALID_REQUEST`.
- `client.close()` wakes blocked stream readers and cancels the handshake. An ongoing DNS lookup or TCP connection attempt may need to finish first.
- **Callback isolation**: Exceptions raised inside user listeners (`on_peers_changed`, `on_message`, `on_stream`, etc.) are caught and logged per listener without tearing down the control connection.

## Headless Sidecar Flags

`spawn_daemon` supports disabling hardware and network discovery for automated tests.

```python
from connekt import spawn_daemon

with spawn_daemon(
    binary_path="./connekt-hub-headless",
    no_adb=True,
    no_usbmux=True,
    no_udp_discovery=True,
    no_bonjour=True,
    token=None,  # optional: passes --auth-token and attaches to daemon.client
) as daemon:
    ...
```
