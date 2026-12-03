# `adbcom` Python Client SDK

Zero-dependency Python 3.9+ client for `adbcom-daemon` (pure Python standard library).

## Quick Start (Managed Sidecar)

```python
from adbcom import spawn_daemon

with spawn_daemon(binary_path="./adbcom-daemon") as daemon:
    client = daemon.client
    net = client.channel("network")
    net.on_message(lambda m: print("HTTP:", m.src, m.text))

    peers = client.list_peers()
    print(client.channel("echo").request_text(peers[0].peer_id, "hello"))
```

## Quick Start (Connect to Running Daemon)

```python
from adbcom import AdbcomClient

client = AdbcomClient("http://127.0.0.1:9527")
client.connect()
```
