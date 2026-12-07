# PC Control API (v1)

Use this API to build a desktop tool that controls a Hub. Use HTTP to list connected apps, send messages or get replies. The Control WebSocket at `/api/v1/control` receives events, answers requests and transfers files. Both interfaces are available in the full and headless Hub builds.

To join the Hub as a connected app, use the [Web Client SDK](/sdks/web). It connects to `/ws` using the address from `hub.url`.

## 1. Quick reference

These examples use the demo address. The [Node.js](/sdks/typescript) and [Python](/sdks/python) SDKs choose free ports and handle these calls for you.

| Task | Method and URL |
| :--- | :--- |
| Check the Hub | `GET http://127.0.0.1:9527/api/v1/health` |
| Find recipients | `GET http://127.0.0.1:9527/api/v1/peers` |
| Send a message | `POST http://127.0.0.1:9527/api/v1/send` |
| Get a reply | `POST http://127.0.0.1:9527/api/v1/request` |
| Receive events and transfer files | `ws://127.0.0.1:9527/api/v1/control` |

To try a request, [run the full demo](/guide/demos#build-run) and open the [Browser Companion](http://127.0.0.1:9527/m). Leave this Web Client connected and list the apps from your terminal.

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

Give each product its own Hub and `app_id`. Use the matching address and app ID in each Client. Each call picks a free port.

```js
import { ConnektHub } from "@connekt/hub";

const a = await ConnektHub.create({ appId: "app-a" });
const b = await ConnektHub.create({ appId: "app-b" });
console.log(a.url, b.url);
// Close both Hubs when the app exits.
```

| SDK | Single group | Multiple Hubs / switch group |
| :--- | :--- | :--- |
| **Android** | `ConnektClient.init(ctx) { appId = "app-a" }` | Use a separate `ConnektClient.create(ctx, ConnektConfig(appId = "app-b"))` and call `start()` on it. |
| **iOS** | `ConnektClient.start { $0.appId = "app-a" }` | Use separate `ConnektClient(config:)`, or re-register listeners after `ConnektClient.start` switches `appId`. |
| **Browser** | `await ConnektClient.connect({ appId: "app-a", url })` | Call `await ConnektClient.connect({ appId, url })` once for each Hub, using its own address and app ID. |
| **Node / Python** | `await ConnektHub.create({ appId })` / `ConnektHub.create(app_id=...)` | Create one Hub per product. |
| **Rust** | `ConnektHub::builder().with_app_id("app-a")` | One `ConnektHub` per `app_id`. |
| **Raw HTTP / WS** | Append `?app_id=app-a` | `/api/v1/health` works without `?app_id=` to inspect the Hub's scope. |

Anyone can read the app ID. A [Bearer token](#_4-access-control-cors-shutdown) restricts access to the Control API. Web Clients on `/ws` do not use that token.

## 2. HTTP REST API

Send text as `"utf8"` (default) or set `payload_encoding` to `"base64"` for binary data. Check `payload_encoding` when reading a reply. The decoded payload limit is 16 MiB. Stream larger files.

### `GET /api/v1/health`

```json
{
  "app_id": "",
  "status": "ok",
  "version": "0.3.0",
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
      "sdk_version": "0.3.0",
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

### Events from the Hub to your tool {#hub-→-client-events}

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

**Registration error.** Another control connection already handles requests on this channel.

```json
{
  "event": "error",
  "err_code": "INVALID_REQUEST",
  "err_msg": "Request channel already registered: echo",
  "conflicting_requests": ["echo"]
}
```

### Actions from your tool to the Hub {#client-→-hub-actions}

#### 1) `subscribe` & `request_channels`

List the channels you want to monitor in `channels`. Include the full list of channels you want to answer in `request_channels` on each subscription. Omitting it or sending `[]` means you only listen. A message filter by itself never claims a request.

```json
{
  "action": "subscribe",
  "channels": ["echo"],
  "peers": [],
  "request_channels": ["echo"]
}
```

Only one control connection can answer requests on a channel at a time. Check `conflicting_requests` if registration fails. Send `request_channels: []` to release all your request channels.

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

To receive files, send `{"action":"register_stream","ch":"file_drop"}`. Only one control connection can receive streams on each channel. Use `unregister_stream` when finished.

To upload a file, choose a nonzero **odd** 32-bit unsigned `stream_id`, such as `1`, `3` or `5`. The Hub opens incoming streams with **even** IDs in `0x40000000..=0x7ffffffe`. Use the ID the Hub supplied when replying to an incoming stream. See [stream IDs and direction](/protocol#stream-ids-and-direction).

```json
{
  "action": "stream_open",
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

Only `--lan-control` enables remote control. Pass `Authorization: Bearer <token>` with HTTP calls. A browser-based control panel uses `/api/v1/control?token=<token>`. Web Clients connecting to `/ws` do not need the control token.

If a browser gets HTTP `403`, open the page over HTTP instead of `file://` and check the allowed origins. Press Ctrl+C in the terminal to stop the Hub.
