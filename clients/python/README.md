# `connekt` for Python

Control apps and browser tabs from Python 3.9+ using only the standard library.

```bash
pip install connekt
```

## Quick start

[Run the demo Hub](https://connekt.mobra.dev/guide/demos#build-run) and open [the browser demo](http://127.0.0.1:9527/m) in one tab on your computer. Keep it open to answer requests.

Save this as `demo.py` and run `python demo.py`. The terminal should print `ping`.

```python
from connekt import ConnektClient

with ConnektClient("http://127.0.0.1:9527") as client:
    tabs = [
        p for p in client.refresh_peers()
        if p.platform == "web" and p.transports
    ]
    if len(tabs) != 1:
        raise SystemExit("Open exactly one Hub /m tab.")
    reply = client.channel("echo").request_to(tabs[0].peer_id, "ping")
    print(reply.text)
```

Request timeouts use milliseconds (`default_timeout_ms=5000` or `timeout_ms` for one request). Connection and startup timeouts use seconds.

See the [Python guide](https://connekt.mobra.dev/sdks/python) to send files, adjust timeouts, or start a Hub from Python.
