# Python SDK (`connekt`)

Zero-dependency Python **3.9+** SDK built purely on the Python standard library — providing both a PC Control Client and a managed Sidecar runner for `connekt-hub`.

## Installation (PyPI)

```bash
pip install connekt
```

## Quick Start: Managed Sidecar

Ideal for automated QA suites, hardware test benches, and CLI tooling:

```python
from connekt import Target, spawn_daemon

with spawn_daemon(binary_path="./connekt-hub") as daemon:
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
            process_chunk(chunk.bytes)

    stream_sub = client.channel("files").on_stream(handle_file)

    # 2. RPC, multicast send, and binary streaming
    peers = client.refresh_peers()
    targets = [p.peer_id for p in peers[:2]]

    resp = client.channel("echo").request(targets[0], "hello")
    print(resp.text)

    client.channel("notice").send(targets, "group-sync")
    client.channel("notice").send(Target.ALL, "reload")

    with client.channel("files").open_stream(targets, {"mime": "image/png"}) as s:
        s.write(png_bytes)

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

- `try_write()` returns `False` if the stream is already closed. That call sends no chunks. If sending fails, the SDK aborts the stream and raises `ConnektError` with code `STREAM_CANCELLED`. The receiver may have a partial copy. Start a new stream to retry.
- Reconnecting ends open streams. Request handlers can only reply on the connection that received the request. The client applies stream registrations and cancellations made during the handshake before it reports success.
- The client limits each WebSocket message to 32 MiB across all fragments. A stream can carry larger files in separate messages.
- **Per-stream isolation**: A single slow or stalled `InboundStream` never blocks the shared reader thread, RPC responses, peer events, or sibling streams; inbound queues are bounded (`16 MiB` / `256` chunks) and fail overflowed streams cleanly while notifying upstream.
- **Clean cancellation & `close()` wakeup**: Calling `client.close()` wakes all threads blocked on stream reads/writes and invalidates any in-flight `connect()` handshake immediately so no zombie socket or reader thread can survive.
- **Callback isolation**: Exceptions raised inside user listeners (`on_peers_changed`, `on_message`, `on_stream`, etc.) are caught and logged per listener without tearing down the control connection.

## Headless Sidecar Flags

`spawn_daemon` supports fine-grained flags for CI and deterministic testing:

```python
with spawn_daemon(
    binary_path="./connekt-hub-headless",
    no_adb=False,
    no_usbmux=False,
    no_udp_discovery=True,
    no_bonjour=True,
    token=None,  # optional: passes --auth-token and attaches to daemon.client
) as daemon:
    ...
```
