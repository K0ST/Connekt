# Python SDK

Use `connekt` to control connected apps and browser tabs from Python 3.9+. The SDK uses only the standard library.

## Install

```bash
pip install connekt
```

## Send a request and a file

For this example, [run the demo Hub](/guide/demos#build-run) and open [the browser demo](http://127.0.0.1:9527/m) in one tab on your computer. Keep it open. It can answer `echo` requests and receive files on `file_drop`.

Save this as `demo.py` and run `python demo.py`.

```python
from connekt import ConnektClient

with ConnektClient("http://127.0.0.1:9527") as client:
    tabs = [
        p for p in client.refresh_peers()
        if p.platform == "web" and p.transports
    ]
    if len(tabs) != 1:
        raise SystemExit("Open exactly one Hub /m tab.")
    peer_id = tabs[0].peer_id

    reply = client.channel("echo").request_to(peer_id, "ping")
    print(reply.text)

    meta = {"filename": "note.txt", "mime": "text/plain"}
    with client.channel("file_drop").open_stream(peer_id, meta) as out:
        out.write(b"Hello from Python")
```

The terminal prints `ping`. In the browser, open **Apps → File Drop** to find `note.txt`.

To send a message without waiting for a reply, use `client.channel("chat").send_to(peer_id, "hello")` inside the client’s `with` block.

## Timeout units

| Setting | Unit |
| --- | --- |
| `ConnektClient(default_timeout_ms=5000)` | Milliseconds for each request by default |
| `channel.request_to(peer_id, "ping", timeout_ms=3000)` | Milliseconds for this request |
| `client.connect(timeout=5.0)` | Seconds to connect |
| `spawn_daemon(startup_timeout=10.0)` | Seconds to start the Hub |

## Start a Hub from Python

Use `spawn_daemon` when your script needs its own Hub. Devices connected to an existing Hub stay there.

[Download the Hub](https://github.com/K0ST/Connekt/releases/latest) separately and set `binary_path` to the executable. This example checks the Hub locally with USB and network discovery turned off.

```python
from connekt import spawn_daemon

with spawn_daemon(
    binary_path="./connekt-hub",
    no_adb=True, no_usbmux=True,
    no_udp_discovery=True, no_bonjour=True,
) as hub:
    print(hub.client.health()["status"])  # ok
```

The Hub stops when the `with` block ends. If you send a file, wait for the receiver to confirm it arrived before leaving the block.
