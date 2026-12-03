# `adbcom` Python Client SDK

Zero-dependency Python 3.9+ client for `adbcom-daemon` (pure Python standard library) with the
same orthogonal API model as the Android and TypeScript SDKs:

- **Root `AdbcomClient`**: `connect`, `close`, `health`, `peers`, `refresh_peers`, `on_peers_changed`, `subscribe_filter`, `channel(name)`, `on_any_message`
- **Channel `AdbcomChannel`**: `send`, `request`, `on_message`, `on_request`
- **Unified types**: `Payload` (`.text`, `.bytes`, `.json()`), `Target.ALL`, `Subscription.cancel()`

## Quick Start (Managed Sidecar)

```python
from adbcom import Target, spawn_daemon

with spawn_daemon(binary_path="./adbcom-daemon") as daemon:
    client = daemon.client
    sub = client.channel("network").on_message(lambda m: print("HTTP:", m.src, m.text))

    peers = client.refresh_peers()
    resp = client.channel("echo").request(peers[0].peer_id, "hello")
    print(resp.text)

    client.channel("notice").send(Target.ALL, "reload")
    sub.cancel()
```

## Quick Start (Connect to Running Daemon)

```python
from adbcom import AdbcomClient

with AdbcomClient("http://127.0.0.1:9527") as client:
    print(client.refresh_peers())
```
