# Python Hub SDK

Your Python app creates a Hub. Each mobile app or browser tab connects to it as a Client.

## Install

```bash
python -m pip install connekt-hub
```

Python 3.9+ is supported on macOS (Apple silicon and Intel), Windows x64 and Linux x64 with a compatible glibc. pip selects a package that already includes the Hub. Importing the SDK starts nothing, and starting the Hub requires no download.

## Start and stop a Hub

Save this as `hub.py` and run `python hub.py`. Send `ping` from a [Web](/sdks/web#connect), [Android](/sdks/android#get-your-first-reply) or [Swift](/sdks/ios#connect) Client. The Hub replies with `ping` and prints messages sent on `chat`.

```python
from connekt_hub import ConnektHub

with ConnektHub.create() as hub:
    hub.channel("echo").on_request(lambda request: request.payload)
    hub.channel("chat").on_message(lambda message: print(message.text))
    print(hub.url)
    input("Press Enter to stop the Hub\n")
```

`create()` returns when the Hub is ready. The Hub stops when the block ends, even if an exception occurs. If your app manages its own lifetime, call `hub.close()` when it exits.

By default the Hub accepts USB connections and Clients on this computer. Use `usb=False` to leave USB devices alone. To let other devices connect over a trusted local network, use `wifi=True` and share an address from `hub.lan_urls`. Set `app_id` to the same value on both sides to separate apps that run at the same time.

## Talk to a Client

To send a request in the other direction, stop the first script and run this one. Connect the [Web Client with handlers](/sdks/web#receive-requests-and-files) using the new `hub.url`. The Python terminal should print `ping`.

```python
from connekt_hub import ConnektHub

with ConnektHub.create() as hub:
    print(hub.url, flush=True)
    client = hub.wait_for_client(package_name="example.web", timeout_ms=60000)
    reply = client.channel("echo").request("ping")
    print(reply.text)
```

`wait_for_client()` returns immediately if one Client matches, or waits up to 30 seconds by default. If several match, select one with `id`, `device_id` or `package_name`. Inspect `hub.clients` to see who is online.

## Send a message or a file

Use these calls inside the same `with` block after selecting a Client. The receiving app must handle the corresponding channels.

```python
client.channel("chat").send("hello")
hub.channel("chat").broadcast("hello everyone")

meta = {"filename": "note.txt", "mime": "text/plain"}
with client.channel("files").open_stream(meta) as out:
    out.write(b"Hello from Python")
```

Keep the Hub open until the receiver confirms the file arrived. Register handlers with `hub.channel("chat").on_message(...)`, `hub.on_client_connected(...)` or `hub.on_client_disconnected(...)`. Call `cancel()` on the returned subscription to stop listening.

## Timeouts

| Setting | Default |
| --- | --- |
| `ConnektHub.create(startup_timeout=10.0)` | 10 seconds to start the Hub |
| `ConnektHub.create(default_timeout_ms=5000)` | 5,000 milliseconds per request |
| `hub.wait_for_client(timeout_ms=30000)` | 30,000 milliseconds to find a Client |

Pass `timeout_ms` to `request()` to override the default for one call.
