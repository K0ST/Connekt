# Connekt Hub for Python (`connekt-hub`)

Run a Connekt Hub inside a Python 3.9+ application to exchange messages, RPC requests, binary streams, and verified files with Android, iOS, macOS, and browser Clients over USB and encrypted paired Wi-Fi.

## Install

```bash
python -m pip install connekt-hub
```

The wheel bundles the native Hub runtime for macOS (Apple silicon or Intel), Windows x64, and Linux x64 with compatible glibc. Importing the package starts nothing; `ConnektHub.create()` starts the local Hub and waits until it is ready with no extra downloads.

## Quick start

Save this as `hub.py`, run `python hub.py`, and connect a [Web Client](https://connekt.mobra.dev/sdks/web) using the printed `hub.url`:

```python
from connekt_hub import AdvancedOptions, ConnektHub, Payload

with ConnektHub.create(advanced=AdvancedOptions(startup_timeout_ms=15_000)) as hub:
    with hub.channel("chat").on_message(lambda msg: print(msg.text)):
        hub.channel("echo").on_request(
            lambda req: Payload.json({"echo": req.text}) if req.text else Payload.EMPTY
        )
        print("Local Web Client URL:", hub.url)
        print("Paired LAN TLS URLs:", hub.paired_lan_urls)
        input("Press Enter to stop the Hub\n")
```

To query a connected Client through its `ClientChannel`:

```python
from connekt_hub import ConnektHub

with ConnektHub.create() as hub:
    print(hub.url, flush=True)
    client = hub.wait_for_client(package_name="example.web", timeout_ms=60_000)
    reply = client.channel("echo").request("ping")
    print(reply.text)
```

`ConnektHub` and `Subscription` both support `with` context managers for automatic cleanup. Use `Payload.json(value)` to serialize JSON replies (`payload.json()` decodes on instances) and `Payload.EMPTY` for an empty payload. See the [Python Hub guide](https://connekt.mobra.dev/sdks/python#start-and-stop-a-hub).

## Connection policy, pairing and Android USB (AOA)

By default, `ConnektHub.create()` enables USB (ADB, Android USB Accessory / AOA, iOS `usbmux`) and encrypted paired LAN TLS with USB preferred, plus loopback WebSocket access (`hub.url`) for local Web Clients.

```python
from connekt_hub import AndroidUsbConfig, ConnektHub, PairingConfig

with ConnektHub.create(
    transports=["lan", "usb"],
    pairing=PairingConfig(mode="required"),
    android_usb=AndroidUsbConfig(mode="auto"),
) as hub:
    # Create a one-time 6-digit wireless pairing code and QR URI:
    code = hub.create_pairing_code(ttl_ms=120_000, max_uses=1)
    print("Pair code:", code.code, "QR:", code.qr_payload)

    # Or handle incoming wireless pairing approval requests:
    with hub.on_pairing_request(lambda req: req.approve()):
        print("Paired peers:", hub.list_paired_clients())
```

- **Connection policy (`transports`)**: Pass `transports=["lan", "usb"]` to prefer Wi-Fi with verified wired USB as backup, `["usb"]` for verified wired USB only (disables `hub.url`), or `["lan"]` for LAN only. Read `client.connection` to inspect active/standby transports and live `PathInfo` metrics. See [Multipath and failover](https://connekt.mobra.dev/guide/architecture#multipath-and-failover).
- **USB and wireless pairing**: Wired USB connections enroll pinned-TLS credentials automatically. Use `create_pairing_code(...)` or `on_pairing_request(...)` for cable-free pairing, and manage saved devices with `hub.list_paired_clients()` and `hub.forget_client(peer_id)`. For unpaired LAN Clients (such as browsers on a trusted local network), pass `pairing=PairingConfig(mode="optional")` (or `pairing={"mode": "optional"}`) and share an address from `hub.lan_urls`. See [USB and wireless pairing](https://connekt.mobra.dev/guide/architecture#usb-pairing).
- **Android USB Accessory (AOA)**: Configure `android_usb=AndroidUsbConfig(mode="auto" | "adb" | "aoa", ...)` and inspect or connect attached devices with `hub.list_android_usb_devices()` and `hub.connect_android_usb(device_id)`. See [Android USB (ADB & AOA)](https://connekt.mobra.dev/guide/android-usb).

## Verified file transfers and multipath

Send and receive verified files with SHA-256 receipts, per-transfer rate caps (`max_bytes_per_sec`), and metadata inspection:

```python
from pathlib import Path
from connekt_hub import ConnektHub

with ConnektHub.create() as hub:
    phone = hub.wait_for_client(id="phone-a")
    assets = hub.channel("assets")

    def receive(file):
        if file.src != phone.id:
            return file.reject("Unexpected sender")
        print(file.name, file.meta.get("projectId"))
        file.save_to(Path("inbox"), max_bytes=20 * 1024 * 1024)

    with assets.on_file(receive):
        receipt = phone.channel("assets").send_file(
            "poster.png",
            meta={"projectId": "10086"},
            max_bytes_per_sec=10 * 1024 * 1024,
        )
        print(receipt.name, receipt.sha256)
        input("Press Enter to stop receiving files\n")
```

- **Native Rust sidecar delegation**: Local Hubs natively delegate file sends and receives directly through the bundled Rust Hub sidecar. Transfers get full USB + Wi-Fi multipath aggregation (including dynamic cable join), automatic checkpoint resume, and atomic no-clobber disk saves across filesystems including exFAT.
- **Single, group, and broadcast sends**: Call `client.channel("assets").send_file(path)` for a single `FileReceipt`, or `assets.send_file_to([a.id, b.id], path)` and `assets.broadcast_file(path)` for per-peer `FileResult` entries. If a result's `status` is `"unconfirmed"`, keep the original and check the destination before retrying.
- **Progress, throttling, and cancellation**: Pass `on_progress` (inspect `by_path`, `segments`, `resumed_bytes`), `max_bytes_per_sec`, `timeout_ms` for inactivity, and a `threading.Event` as `cancel_event` to cancel the whole send. Call `progress.cancel()` on a progress event to cancel a single recipient even while queued.
- **Naming, metadata, and storage errors**: `file.save_to(directory, max_bytes=...)` creates missing directories and appends a numbered suffix (`photo (1).png`) on collisions; pass an explicit `name=` to require an exact unused filename without overwriting. `meta` holds string keys and values up to 8,192 bytes of compact UTF-8 JSON (treat incoming values as untrusted and choose local paths yourself). Storage errors report `PERMISSION_DENIED`, `INSUFFICIENT_STORAGE`, `DESTINATION_UNAVAILABLE`, or `STORAGE_UNSUPPORTED` in `ConnektError.code` (or `result.error.code`) without exposing local paths.

See [Python file transfers](https://connekt.mobra.dev/sdks/python#send-and-receive-files), [Multipath and resume](https://connekt.mobra.dev/file-transfer#multipath-and-resume), [Progress and segments](https://connekt.mobra.dev/file-transfer#progress-and-segments), and [Storage, permissions and WebViews](https://connekt.mobra.dev/guide/storage-and-webviews).

## Handler registration and reliability

- After registering a Hub handler, call `channel.wait_for_registration("request")`, `"stream"`, or `"file"` to confirm ownership on the active Hub connection (a conflicting registration raises `NO_HANDLER`).
- Long-running request handlers can check `request.cancelled.is_set()` or wait on `request.cancelled` to stop promptly if the control connection closes.
- Message callbacks preserve arrival order per sender and channel (and across channels for a global observer). If local callbacks fall behind by 1,024 waiting messages or 16 MiB, additional ordinary messages are dropped and counted in `hub.message_handler_rejections` while request replies and stream control keep flowing. Use `request()` when you need remote confirmation.
