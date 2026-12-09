# Python Hub SDK

Your Python app creates a Hub backed by the bundled native Rust runtime. Each mobile app or browser tab connects to it as a Client.

## Install

```bash
python -m pip install connekt-hub
```

Python 3.9+ is supported on macOS (Apple silicon and Intel), Windows x64 and Linux x64 with a compatible glibc. pip installs a wheel that already includes the Hub executable. Importing the SDK starts nothing, and starting the Hub requires no download.

## Start and stop a Hub

Save this as `hub.py` and run `python hub.py`. Send `ping` from a [Web](/sdks/web#connect), [Android](/sdks/android#get-your-first-reply) or [Swift](/sdks/ios#connect) Client. The Hub replies with `ping` and prints messages sent on `chat`.

```python
from connekt_hub import ConnektHub

with ConnektHub.create() as hub:
    hub.channel("echo").on_request(lambda request: request.payload)
    hub.channel("chat").on_message(lambda message: print(message.text))
    print("Local Web URL:", hub.url)
    print("Paired TLS URLs:", hub.paired_lan_urls)
    input("Press Enter to stop the Hub\n")
```

`create()` returns as soon as the Hub is ready. The Hub stops cleanly when the `with` block exits, even if an exception occurs. If your app manages its own lifetime, call `hub.close()` when it exits.

By default, the Hub enables USB and LAN (USB preferred), pairs phones on their first wired USB connection, exposes encrypted TLS endpoints on `hub.paired_lan_urls`, and accepts local Web Clients on `hub.url`. Set `app_id` to the same value on both sides to isolate separate apps running concurrently.

### Connection policy {#connection-policy}

To prefer LAN when both USB and Wi-Fi are connected, put `"lan"` first in `transports`:

```python
from connekt_hub import ConnektHub

with ConnektHub.create(transports=["lan", "usb"]) as hub:
    client = hub.wait_for_client()
    print(client.connection.active, client.connection.paths)
```

To also accept unpaired LAN Clients (such as browsers on another device on a trusted local network), pass `pairing=PairingConfig(mode="optional")` (or `pairing={"mode": "optional"}`) and share an address from `hub.lan_urls`. Paired phones keep using their encrypted pinned-TLS connection.

Setting `transports=["usb"]` disables local browser access and reading `hub.url` raises `ConnektError`. See [connection policy](../guide/architecture.md#connection-policy).

### Wireless pairing

Pair mobile apps over Wi-Fi without a USB cable using a one-time 6-digit code / QR URI or an approval prompt with 6-digit SAS verification:

```python
from connekt_hub import ConnektHub

with ConnektHub.create() as hub:
    # 1) QR code or 6-digit short code (CPace-X25519 PAKE)
    pairing = hub.create_pairing_code(ttl_ms=120_000, max_uses=1)
    print("Code:", pairing.code, "QR:", pairing.qr_payload)

    # 2) LAN discovery + 6-digit SAS approval (Subscription supports `with`)
    def on_request(req):
        print(f"Pair {req.app_name} ({req.model})? SAS: {req.verification_code}")
        req.approve()  # or req.reject()

    with hub.on_pairing_request(on_request):
        input("Press Enter to stop accepting pairing requests\n")
```

Use `pairing.cancel()`, `hub.list_paired_clients()`, and `hub.forget_client(peer_id)` to manage active codes and saved devices.

## Talk to a Client

Stop the first script and run this one, then connect the [Web Client with handlers](/sdks/web#receive-requests-and-files) using the printed `hub.url`. `Payload.json(...)`, `Payload.EMPTY`, and `Subscription` context managers keep handlers concise:

```python
from connekt_hub import ConnektHub, Payload

with ConnektHub.create() as hub:
    print(hub.url, flush=True)
    client = hub.wait_for_client(package_name="example.web", timeout_ms=60_000)

    with hub.channel("chat").on_message(lambda m: print(m.src, m.text)):
        reply = client.channel("echo").request(Payload.json({"cmd": "ping"}))
        print(reply.json())
        client.channel("events").send(Payload.EMPTY)
```

`wait_for_client()` returns immediately if one Client matches, or waits up to 30 seconds by default (`timeout_ms`). Narrow the match with `id`, `device_id`, or `package_name`. Inspect `hub.clients` for all online Clients. If the Hub closes while waiting, `wait_for_client()` raises `ConnektError` with `code == "HUB_CLOSED"`.

## Send and receive files

Verified file transfers delegate both outbound sends and inbound receives directly to the bundled Rust Hub sidecar over loopback. Python apps automatically get full native **multipath USB + Wi-Fi aggregation** (files >= 2 MiB, including dynamic USB hot-plug join), **automatic resume checkpoints** (>= 256 KiB in `.connekt-file-state/`), unified numbered collision naming (`photo (1).png`), and **atomic no-clobber publication** across APFS, ext4, NTFS and exFAT — without streaming file bytes through Python.

Use this code inside the `with ConnektHub.create() as hub:` block after selecting a trusted `client`:

```python
import threading

files = hub.channel("assets")


def receive(incoming):
    if incoming.src != client.id:
        incoming.reject("Unexpected sender")
        return
    incoming.save_to(
        "./inbox",
        max_bytes=20 * 1024 * 1024,
        on_progress=lambda p: print("rx", p.stage, p.bytes, "/", p.total_bytes),
    )


cancel_event = threading.Event()
with files.on_file(receive):
    receipt = client.channel("assets").send_file(
        "./poster.png",
        meta={"projectId": "10086"},
        max_bytes_per_sec=20 * 1024 * 1024,
        cancel_event=cancel_event,
        on_progress=lambda p: print("tx", p.stage, p.bytes, p.by_path, len(p.segments)),
    )
    print(receipt.name, receipt.sha256)
```

- **Typed send methods:** `client.channel("assets").send_file(path, ...)` and `files.send_file_to(client.id, path, ...)` return a `FileReceipt`. `files.send_file_to([a.id, b.id], path, ...)` and `files.broadcast_file(path, ...)` return `List[FileResult]`. Check each `result.status`; keep the original if `result.status == "unconfirmed"`.
- **Save rules:** `incoming.save_to(directory, name=..., max_bytes=..., on_progress=...)` creates missing directories and appends a numbered suffix (`photo (1).png`) on collision unless an explicit `name` is set (which fails if the target already exists).
- **Cancellation:** Set `cancel_event` (`threading.Event`) to abort a send, or call `progress.cancel()` inside `on_progress` to cancel one recipient.

See [file transfers](../file-transfer.md) for multipath, resume, progress segments and cancellation, and [desktop storage](../guide/storage-and-webviews.md#desktop-hubs) for permissions and errors.

## Messages and raw streams

Use `client.channel(name)` for one Client or `hub.channel(name)` for a broadcast. Use `open_stream` and `on_stream` for live data such as [video](../guide/video-stream.md) or unbuffered byte streams:

```python
client.channel("chat").send("hello")
hub.channel("chat").broadcast("hello everyone")

meta = {"filename": "note.txt", "mime": "text/plain"}
with client.channel("files").open_stream(meta) as out:
    out.write(b"Hello from Python")
```

Register lifecycle hooks with `hub.on_client_connected(...)` or `hub.on_client_disconnected(...)`. Every `Subscription` supports both `sub.cancel()` and `with sub:`.

## Timeouts and advanced options

| Setting | Default |
| --- | --- |
| `AdvancedOptions(startup_timeout_ms=10_000)` | 10,000 ms to start the Hub (180,000 ms on macOS) |
| `ConnektHub.create(request_timeout_ms=5000)` | 5,000 ms per RPC request |
| `hub.wait_for_client(timeout_ms=30000)` | 30,000 ms to find a matching Client |

```python
from connekt_hub import AdvancedOptions, ConnektHub

with ConnektHub.create(
    request_timeout_ms=5000,
    advanced=AdvancedOptions(startup_timeout_ms=30_000),
) as hub:
    print(hub.url)
```

`AdvancedOptions` also accepts `adb_reverse_port`, `usbmux_port_range`, `lan_discovery_port`, `enable_udp_discovery`, `enable_bonjour`, `binary_path`, and the backwards-compatible `startup_timeout` (seconds) alias. Pass `timeout_ms` to `request()` to override the default for one call.

## Android USB accessory mode

Connect an Android phone over USB with debugging turned off by passing `android_usb=AndroidUsbConfig(mode="auto", accessory=UsbAccessoryIdentity(manufacturer="MyCompany", model="MyApp Hub"))` to `ConnektHub.create(...)`, listing candidates with `hub.list_android_usb_devices()`, and connecting a selected device with `hub.connect_android_usb(device_id)`. See [Android USB setup and examples](../guide/android-usb.md).
