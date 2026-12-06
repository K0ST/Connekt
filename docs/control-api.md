# PC Control API (v1)

Use HTTP to list connected apps, send a message or get a reply. Use the Control WebSocket to receive events, answer requests or transfer files. Both are available in `connekt-hub` and `connekt-hub-headless`.

## 1. Quick reference

By default, run these calls on the Hub computer.

| Task | Method and URL |
| :--- | :--- |
| Check the Hub | `GET http://127.0.0.1:9527/api/v1/health` |
| Find recipients | `GET http://127.0.0.1:9527/api/v1/peers` |
| Send a message | `POST http://127.0.0.1:9527/api/v1/send` |
| Get a reply | `POST http://127.0.0.1:9527/api/v1/request` |
| Receive events and transfer files | `ws://127.0.0.1:9527/api/v1/control` |

To try a request, start the full Hub and open [the browser companion](http://127.0.0.1:9527/m). Leave the tab open and list the connected apps.

```bash
curl -s http://127.0.0.1:9527/api/v1/peers
```

Replace `web:abc123` with the tab's `peer_id`. You should see `"ok":true` and `"payload":"ping"` in the reply.

```bash
curl -s -X POST http://127.0.0.1:9527/api/v1/request \
  -H 'Content-Type: application/json' \
  -d '{"dst":"web:abc123","ch":"echo","payload":"ping","timeout_ms":5000}'
```

### How to read a response {#http-status-vs-business-ok}

Check the HTTP status and the JSON field `ok`. HTTP `200` alone does not guarantee success.

| Outcome | HTTP | Body (`ok` / `err_code`) |
| :--- | :---: | :--- |
| Success | `200` | `ok: true` (`delivered_count` on `/send`, `payload` on `/request`) |
| No handler or handler failed | **`200`** | **`ok: false`**, `NO_HANDLER` or `HANDLER_ERROR` |
| Bad input or `"*"` on `/request` | `400` | `ok: false`, `INVALID_REQUEST` |
| Missing/bad Bearer token | `401` | `ok: false`, `UNAUTHORIZED` (`WWW-Authenticate: Bearer`) |
| Remote control disabled or browser origin blocked | `403` | `ok: false`, `FORBIDDEN` |
| Single target offline on `/send` or `/request` | `404` | `ok: false`, `PEER_OFFLINE` |
| Wrong `?app_id=` for named Hub | `409` | `err_code: "APP_ID_MISMATCH"` + header `x-connekt-error` |
| Request or single send timed out | `504` | `ok: false`, `TIMEOUT` |

## Separate products

Give each product its own Hub and `app_id`. Run these commands in separate terminals. Each Hub picks a free port and prints its URLs. Use the matching URL and app ID in each client.

```bash
connekt-hub --app-id app-a --ready-json
connekt-hub --app-id app-b --ready-json
```

| Client | Single group | Multiple Hubs / switch group |
| :--- | :--- | :--- |
| **Android** | `Connekt.init(ctx) { appId = "app-a" }` | Use a separate `ConnektClient.create(ctx, ConnektConfig(appId = "app-b"))` and call `start()` on it. |
| **iOS** | `Connekt.start { $0.appId = "app-a" }` | Use separate `ConnektClient(config:)`, or re-register listeners after `Connekt.start` switches `appId`. |
| **Browser** | `Connekt.connect({ appId: "app-a", url })` | Create a `new ConnektPeer({ appId })` for each group. |
| **Node / Python** | `ConnektClient.connect({ appId, baseUrl })` / `ConnektClient(url, app_id=...)` | One client per Hub URL / `app_id`. |
| **Rust** | `ConnektHub::builder().with_app_id("app-a")` | One `ConnektHub` per `app_id`. |
| **Raw HTTP / WS** | Append `?app_id=app-a` | `/api/v1/health` works without `?app_id=` to inspect the Hub's scope. |

Use a Bearer token to restrict access. Anyone can read the app ID.

## 2. HTTP REST API

Send text as `"utf8"` (default) or set `payload_encoding` to `"base64"` for binary data. Check `payload_encoding` when reading a reply. The decoded payload limit is 16 MiB. Stream larger files.

### `GET /api/v1/health`

```json
{
  "app_id": "",
  "status": "ok",
  "version": "0.2.0",
  "web_ui": true,
  "uptime_ms": 48210,
  "transports": {
    "adb": { "enabled": true, "reverse_port": 19527 },
    "usbmux": { "enabled": true, "port_range": [19530, 19539] },
    "lan_ws": {
      "enabled": true,
      "listen": "0.0.0.0:9527",
      "lan_urls": ["ws://192.168.1.10:9527/ws"]
    },
    "bonjour": { "enabled": true }
  },
  "online_peers": 3,
  "reconnecting_peers": 0
}
```

Use `lan_urls`, when present, to connect a phone on the same network.

### `GET /api/v1/peers`

Choose a `peer_id` with at least one entry in `transports`. An empty list means the app is reconnecting.

```json
{
  "peers": [
    {
      "peer_id": "a1b2c3d4/com.demo.shop",
      "device_id": "dev-9f8e7d6c",
      "serial": "DEVICE_SERIAL",
      "package_name": "com.demo.shop",
      "app_name": "Demo Shop",
      "process_name": "com.demo.shop",
      "pid": 14820,
      "platform": "android",
      "model": "Pixel 9",
      "manufacturer": "Google",
      "os_version": "15",
      "sdk_version": "0.2.0",
      "transports": ["adb", "lan"],
      "active_transport": "adb",
      "connected_at_ms": 1764759600000
    }
  ]
}
```

### `POST /api/v1/send`

Set `dst` to one `peer_id`, a list of peer IDs, or `"*"` for all peers.

- **One recipient.** An offline target returns HTTP `404` with `PEER_OFFLINE`.
- **Multiple recipients or broadcast.** Check `delivered_count` even when `ok` is true. If both targets in `["a", "b"]` are offline, the Hub can return HTTP `200` with `delivered_count: 0`.

The count shows how many recipients the Hub queued a message for. Use `/request` when you need confirmation from the receiving app.

```json
{
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "cmd",
  "payload_encoding": "utf8",
  "payload": "{\"action\":\"refresh\"}"
}
```

Successful send (`200 OK`)

```json
{
  "ok": true,
  "delivered_count": 1
}
```

### `POST /api/v1/request`

Send to one `peer_id` and wait for a reply on the same channel. The default timeout is 5,000 ms.

```json
{
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "layout",
  "payload_encoding": "utf8",
  "payload": "{\"cmd\":\"dump_tree\"}",
  "timeout_ms": 5000
}
```

Successful reply (`200 OK`)

```json
{
  "ok": true,
  "src": "a1b2c3d4/com.demo.shop",
  "ch": "layout",
  "payload_encoding": "utf8",
  "payload": "{\"root\":\"DecorView\"}"
}
```

No handler (`200 OK`, `ok: false`)

```json
{
  "ok": false,
  "ch": "layout",
  "err_code": "NO_HANDLER",
  "err_msg": "no request handler registered for channel 'layout'"
}
```

## 3. Control WebSocket (`WS /api/v1/control`)

Send actions and read events as JSON. Use binary messages for file data.

### Hub → Client events

**Connected apps.** Replace your list when `peer_list` arrives. Each entry has the same fields as [GET /api/v1/peers](#get-api-v1-peers). Apply `peer_online`, `peer_updated` and `peer_offline` events as they arrive.

```json
{
  "event": "peer_offline",
  "peer_id": "a1b2c3d4/com.demo.shop"
}
```

**Message**

```json
{
  "event": "message",
  "src": "a1b2c3d4/com.demo.shop",
  "dst": "pc",
  "ch": "network",
  "payload_encoding": "utf8",
  "payload": "{\"status\":200}",
  "ts_ms": 1764759612345
}
```

**Incoming request.** Reply on this connection using the same `req_id`.

```json
{
  "event": "request",
  "req_id": 42,
  "src": "a1b2c3d4/com.demo.shop",
  "ch": "echo",
  "payload_encoding": "utf8",
  "payload": "ping",
  "ts_ms": 1764759612350
}
```

**Traffic.** Set `include_traffic` to `true` when subscribing to see these events.

```json
{
  "event": "traffic",
  "kind": "data",
  "src": "pc",
  "dst": "",
  "dsts": ["d1/appA", "d2/appB"],
  "ch": "notice",
  "bytes": 21,
  "ok": true,
  "transport": "adb",
  "ts_ms": 1764759612400
}
```

**Incoming file.** Match each `stream_close` with its `stream_open` using `stream_id`.

```json
{
  "event": "stream_open",
  "stream_id": 1073741826,
  "src": "a1b2c3d4/com.demo.shop",
  "ch": "file_drop",
  "meta": { "filename": "note.txt" }
}
```

```json
{
  "event": "stream_close",
  "stream_id": 1073741826,
  "ok": false,
  "err_code": "STREAM_REJECTED",
  "err_msg": "unsupported mime"
}
```

**Registration error.** Another client already answers requests on this channel.

```json
{
  "event": "error",
  "err_code": "INVALID_REQUEST",
  "err_msg": "Request channel already registered: echo",
  "conflicting_requests": ["echo"]
}
```

### Client → Hub actions

#### 1) `subscribe` & `request_channels`

List the channels you want to monitor in `channels`. Always specify `request_channels` for the requests you want to answer. Set it to `[]` to listen without answering.

```json
{
  "action": "subscribe",
  "channels": ["echo"],
  "peers": [],
  "request_channels": ["echo"]
}
```

Only one client can register to answer requests on a channel at a time. Check `conflicting_requests` if registration fails. Send `request_channels: []` to release all your request channels.

#### 2) `send`

```json
{
  "action": "send",
  "dst": ["d1/appA", "d2/appB"],
  "ch": "cmd",
  "payload_encoding": "utf8",
  "payload": "hello"
}
```

WebSocket `send` reports errors only. Use HTTP `/send` for a count or `/request` for a reply.

#### 3) `request` & `respond`

```json
{
  "action": "request",
  "call_id": "c-1001",
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "layout",
  "payload_encoding": "utf8",
  "payload": "{\"depth\":3}",
  "timeout_ms": 5000
}
```

Match the `request_result` event to your `call_id` and check `ok`. To answer an incoming `request`, send `respond` with its `req_id` and use the sender’s `src` as `dst`.

```json
{
  "action": "respond",
  "req_id": 42,
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "echo",
  "ok": true,
  "payload_encoding": "utf8",
  "payload": "ping"
}
```

#### 4) Streams (`register_stream`, `stream_open`, Binary chunks, `stream_close`)

To receive files, send `{"action":"register_stream","ch":"file_drop"}`. Only one client can register each channel. Use `unregister_stream` when finished.

To upload a file, choose a positive odd `stream_id` and set `strict_stream_ids` to `true`.

```json
{
  "action": "stream_open",
  "strict_stream_ids": true,
  "stream_id": 1,
  "dst": ["d1/appA", "d2/appB"],
  "ch": "file_drop",
  "meta": { "filename": "photo.png", "mime": "image/png" }
}
```

Start each binary message with the four-byte `stream_id` (big-endian), followed by the file data. Send `stream_close` with `ok: true` to finish or `ok: false` to cancel or reject a transfer.

```json
{
  "action": "stream_close",
  "stream_id": 1,
  "ok": true
}
```

```json
{
  "action": "stream_close",
  "stream_id": 1073741826,
  "ok": false,
  "err_code": "STREAM_REJECTED",
  "err_msg": "unsupported mime"
}
```

To confirm a file was saved, ask the receiver to send a message after saving it.

## 4. Access control, CORS & shutdown

| Flag | Environment variable | Effect |
| :--- | :--- | :--- |
| `--lan-control` | `CONNEKT_LAN_CONTROL` | Allows remote control on the local network and requires a Bearer token. If you omit `--auth-token`, the Hub prints a generated token at startup. |
| `--auth-token <token>` | `CONNEKT_AUTH_TOKEN` | Requires the token even on the Hub computer. |
| `--allow-origin <url>` | `CONNEKT_ALLOW_ORIGIN` | Allows a browser app from this origin. Repeat the flag for more origins. |

Only `--lan-control` enables remote control. Pass `Authorization: Bearer <token>` with HTTP calls. For a browser WebSocket, use `?token=<token>`.

If a browser gets HTTP `403`, open the page over HTTP instead of `file://` and check the allowed origins. Press Ctrl+C in the terminal to stop the Hub.
