# `connekt` Python Client SDK

Use Python 3.9+ to control a running Hub or start one from your script. This client uses only the standard library.

## Install the current checkout

These examples use the channel API from this checkout. The PyPI release `0.1.0` predates it. Replace the two example directories with your local paths. If your project already has a virtual environment, activate it and skip creating a new one.

```bash
cd /path/to/Connekt
cargo build --manifest-path server/Cargo.toml -p connekt-hub
export CONNEKT_HUB="$PWD/server/target/debug/connekt-hub"

cd /path/to/your-app
python3 -m venv .venv
source .venv/bin/activate
python -m pip install /path/to/Connekt/clients/python
```

If you already have a matching Hub, skip the Cargo build and set `CONNEKT_HUB` to its executable path.

## Choose a destination

| Operation | Channel method | Result |
| --- | --- | --- |
| Send to one peer or a sequence of peer IDs | `send_to(to, data)` | Delivery count |
| Send to everyone | `broadcast(data)` | Delivery count |
| Ask one peer for a reply | `request_to(to, data="", timeout_ms=None)` | `Payload` with `.text`, `.bytes`, and `.json()` |
| Open a binary stream | `open_stream(to, meta=None)` | An `OutboundStream` for use with `with` |
| Register a receiver | `on_message(listener)`, `on_request(handler)`, `on_stream(handler)` | A subscription with `cancel()` |

Use `Target.ALL` when the destination is selected at runtime. Requests require one peer ID. Send a string, bytes, or a `Payload` as data.

## Quick Start (Managed Sidecar)

Run this example in the same shell. It prints the Hub status even when no devices are connected. To try the request, connect a device that handles the `echo` channel. For a named Hub, set the same `app_id` on the Hub and its clients.

```python
import os
from connekt import spawn_daemon

with spawn_daemon(
    binary_path=os.environ["CONNEKT_HUB"],
    token=os.environ.get("CONNEKT_AUTH_TOKEN"),
) as daemon:
    client = daemon.client

    print(client.health()["status"])
    msg_sub = client.channel("network").on_message(lambda m: print("HTTP:", m.src, m.text))

    def handle_file(stream):
        if stream.meta.get("mime") == "video/mp4":
            stream.reject("video/mp4 rejected")
            return
        for chunk in stream:
            print("Received bytes", len(chunk))

    stream_sub = client.channel("files").on_stream(handle_file)

    targets = [p.peer_id for p in client.refresh_peers() if p.transports][:2]
    if targets:
        print(client.channel("echo").request_to(targets[0], "hello", timeout_ms=3000).text)
        client.channel("notice").send_to(targets, "group-sync")
        client.channel("notice").broadcast("hello everyone")
        with client.channel("files").open_stream(targets, {"mime": "text/plain"}) as stream:
            stream.write("hello")
    else:
        print("No devices are connected.")

    msg_sub.cancel()
    stream_sub.cancel()
```

## Quick Start (Connect to Running Daemon)

```python
import os
from connekt import ConnektClient

client = ConnektClient("http://127.0.0.1:9527", token=os.environ.get("CONNEKT_AUTH_TOKEN"))
client.connect(timeout=3.0)
try:
    print(client.refresh_peers())
finally:
    client.close()
```

## Reliability & Concurrency Guarantees

- Keep message and peer change callbacks short. They run on the thread that reads WebSocket events. Hand slow work to a worker so other events can be read promptly.
- Read each incoming stream with one iterator at a time. A second active iterator raises `ConnektError("INVALID_REQUEST", ...)` and leaves the first reader's data intact.
- Writes on the same stream finish one at a time. `close()` waits for an active write. `try_write()` returns `False` if the stream is closed or another writer is active. That call sends no chunks. If sending fails, the SDK aborts the stream and raises `ConnektError` with code `STREAM_CANCELLED`. The receiver may have a partial copy. Start a new stream to retry.
- Reconnecting ends open streams. Request handlers can only reply on the connection that received the request. The client applies stream registrations and cancellations made during the handshake before it reports success.
- The client limits each WebSocket message to 32 MiB across all fragments. A stream can carry larger files in separate messages.
- **Strict stream ID parity**: Outbound streams allocate non-zero odd IDs (`1, 3, 5, ...`), disjoint from Hub-allocated even IDs.
- `connect(timeout=...)` waits for the initial peer list, which can be empty. Calling `close()` cancels a pending connection with `ConnektError("CLOSED", ...)`. Once the TCP socket is open, cancellation also interrupts the TLS and WebSocket handshakes. An ongoing DNS lookup or TCP connection attempt may need to finish first.
- **Per-stream isolation & bounded receive queues**: Each `InboundStream` has a bounded receive buffer (`16 MiB` / `256` chunks). A stalled stream fails with `STREAM_CANCELLED` and notifies the sender without ever blocking RPCs, peer events, or sibling streams; `client.close()` wakes all blocked stream readers immediately.
- **Callback fault isolation**: Exceptions raised in `on_peers_changed`, `on_message`, `on_any_message`, or `on_stream` listeners are caught and logged so a faulty callback never terminates the Control WebSocket reader loop or skips sibling listeners.
