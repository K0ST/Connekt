# `connekt` Python Client SDK

Zero-dependency Python 3.9+ client for `connekt-hub` (pure Python standard library) with the same orthogonal API model as the Android, iOS, and TypeScript SDKs:

```bash
pip install connekt
```

- **Root `ConnektClient`**: `connect(timeout=5.0)`, `close`, `health`, `peers`, `refresh_peers`, `on_peers_changed`, `subscribe_filter`, `channel(name)`, `on_any_message`
- **Authentication**: Optional `token="..."` on both `ConnektClient(base_url, token=...)` and `spawn_daemon(..., token=...)` propagates `Authorization: Bearer <token>` on REST calls and `?token=<token>` + `Authorization` on the Control WebSocket.
- **Channel `ConnektChannel`**:
  - `send(to, data)` — single `peer_id`, multicast sequence `Sequence[str]`, or `Target.ALL` (`"*"`)
  - `request(to, data="", timeout_ms=None)` — strict 1-to-1 RPC returning `Payload`
  - `open_stream(to, meta=None)` — 0-RTT binary WebSocket stream (`with ... as s:`, `write`, `try_write`, `close`, `abort`) supporting single peer, subset list, or `Target.ALL`
  - `on_message(listener)` / `on_request(handler)` / `on_stream(handler)` — all return `Subscription` (`cancel()`)
- **Unified types**: `Payload` (`.text`, `.bytes`, `.json()`), `OutboundStream`, `InboundStream` (iterable of `Payload`, `meta`, `reject(reason)`, `cancel(reason)`), `Target.ALL`, `Subscription.cancel()`

## Quick Start (Managed Sidecar)

```python
import os
from connekt import Target, spawn_daemon

with spawn_daemon(
    binary_path="./connekt-hub",
    token=os.environ.get("CONNEKT_TOKEN"),  # optional --auth-token propagation
) as daemon:
    client = daemon.client

    # 1. Incoming DATA & stream handler with early meta reject
    msg_sub = client.channel("network").on_message(lambda m: print("HTTP:", m.src, m.text))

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
        s.write(png_bytes)  # auto-chunked into 64 KiB binary WS frames

    msg_sub.cancel()
    stream_sub.cancel()
```

## Quick Start (Connect to Running Daemon)

```python
import os
from connekt import ConnektClient

client = ConnektClient("http://127.0.0.1:9527", token=os.environ.get("CONNEKT_TOKEN"))
client.connect(timeout=3.0)
try:
    print(client.refresh_peers())
finally:
    client.close()
```

## Reliability & Concurrency Guarantees

- `try_write()` returns `False` if the stream is already closed. That call sends no chunks. If sending fails, the SDK aborts the stream and raises `ConnektError` with code `STREAM_CANCELLED`. The receiver may have a partial copy. Start a new stream to retry.
- Reconnecting ends open streams. Request handlers can only reply on the connection that received the request. The client applies stream registrations and cancellations made during the handshake before it reports success.
- The client limits each WebSocket message to 32 MiB across all fragments. A stream can carry larger files in separate messages.
- **Strict stream ID parity**: Outbound streams allocate non-zero odd IDs (`1, 3, 5, ...`), disjoint from Hub-allocated even IDs.
- **Deterministic connect & cancel-safe close**: `connect(timeout=...)` waits for the initial `peer_list` (succeeding on empty lists and raising `ConnektError` on premature close, malformed frames, or timeout). Calling `close()` while a handshake is in-flight invalidates that attempt, closes the socket cleanly without starting a zombie reader thread, and fails `connect()` with `ConnektError("CLOSED", ...)`. Concurrent `connect()` and rapid reconnects are generation-isolated.
- **Per-stream isolation & bounded receive queues**: Each `InboundStream` has a bounded receive buffer (`16 MiB` / `256` chunks). A stalled stream fails with `STREAM_CANCELLED` and notifies the sender without ever blocking RPCs, peer events, or sibling streams; `client.close()` wakes all blocked stream readers immediately.
- **Callback fault isolation**: Exceptions raised in `on_peers_changed`, `on_message`, `on_any_message`, or `on_stream` listeners are caught and logged so a faulty callback never terminates the Control WebSocket reader loop or skips sibling listeners.
