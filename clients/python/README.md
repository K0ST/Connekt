# Connekt Hub for Python

Run a Hub inside a Python 3.9+ app and exchange messages and files with Android, iOS and Web clients.

```bash
python -m pip install connekt-hub
```

The package includes the Hub for macOS (Apple silicon or Intel), Windows x64 or Linux x64 with compatible glibc. Importing the SDK starts nothing. `create()` starts the local Hub and waits until it is ready, with no further downloads.

Save this as `hub.py` and run `python hub.py`. Use the printed address in the [Web Client example](https://connekt.mobra.dev/sdks/web#connect) on this computer. The browser should print `ping`.

```python
from connekt_hub import ConnektHub

with ConnektHub.create() as hub:
    hub.channel("echo").on_request(lambda request: request.payload)
    hub.channel("chat").on_message(lambda message: print(message.text))
    print(hub.url)
    input("Press Enter to stop the Hub\n")
```

To send a request in the other direction, stop the first script and run this one. Use the new address in the [Web Client with handlers](https://connekt.mobra.dev/sdks/web#receive-requests-and-files).

```python
from connekt_hub import ConnektHub

with ConnektHub.create() as hub:
    print(hub.url, flush=True)
    client = hub.wait_for_client(package_name="example.web", timeout_ms=60000)
    print(client.channel("echo").request("ping").text)
```

The Hub stops when the block ends. See the [Python guide](https://connekt.mobra.dev/sdks/python) for Wi-Fi, client selection and file transfers.
