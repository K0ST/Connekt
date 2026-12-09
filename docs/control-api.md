# PC Control API (v1)

Use this API to build a desktop tool that controls a Hub. Use HTTP to inspect Hub health, list connected apps, manage pairings, send messages or get replies. The Control WebSocket at `/api/v1/control` receives events, answers requests, manages wireless pairing approvals and transfers streams or verified files. Both interfaces are available in the full and headless Hub builds.

To join the Hub as a connected app, use the [Web Client SDK](/sdks/web). It connects to `/ws` using the address from `hub.url`.

## 1. Quick reference

These examples use the default address (`127.0.0.1:9527`). The [Node.js](/sdks/typescript) and [Python](/sdks/python) SDKs choose free ports and handle these calls for you.

| Task | Method and URL |
| :--- | :--- |
| Check the Hub | `GET http://127.0.0.1:9527/api/v1/health` |
| Find recipients | `GET http://127.0.0.1:9527/api/v1/peers` |
| Send a message | `POST http://127.0.0.1:9527/api/v1/send` |
| Get a reply | `POST http://127.0.0.1:9527/api/v1/request` |
| List or connect Android USB devices | `GET` / `POST http://127.0.0.1:9527/api/v1/android-usb` |
| List or forget paired clients (loopback-only) | `GET /api/v1/pairings`, `DELETE /api/v1/pairings/{peer_id}` |
| Create or cancel wireless pairing code (loopback-only) | `POST /api/v1/pairing/codes`, `DELETE /api/v1/pairing/codes/{id}` |
| Approve or reject wireless pairing request (loopback-only) | `POST /api/v1/pairing/requests/{id}/approve`, `POST /api/v1/pairing/requests/{id}/reject` |
| Receive events, pair approvals and transfer streams/files | `ws://127.0.0.1:9527/api/v1/control` |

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
| Remote control disabled, loopback-only route or browser origin blocked | `403` | `ok: false`, `FORBIDDEN` |
| Single target offline on `/send` or `/request` | `404` | `ok: false`, `PEER_OFFLINE` |
| Wrong `?app_id=` for named Hub | `409` | `err_code: "APP_ID_MISMATCH"` + header `x-connekt-error` |
| Request or single send timed out | `504` | `ok: false`, `TIMEOUT` |

### Machine-readable startup (`--ready-json`)

When launched with `--ready-json`, the Hub sends tracing logs to `stderr` and writes a single JSON readiness line to `stdout` once all listeners are bound:

```json
{
  "event": "ready",
  "app_id": "",
  "adb_reverse_port": 19527,
  "usbmux_port_range": [19530, 19539],
  "version": "0.4.0",
  "addr": "127.0.0.1:54321",
  "http_url": "http://127.0.0.1:54321",
  "api_url": "http://127.0.0.1:54321/api/v1",
  "control_ws_url": "ws://127.0.0.1:54321/api/v1/control",
  "device_ws_url": "ws://127.0.0.1:54321/ws",
  "lan_urls": [],
  "paired_lan_urls": ["wss://192.168.1.10:54322/ws"],
  "paired_lan_enabled": true,
  "pairing_mode": "required",
  "adb_enabled": true,
  "usbmux_enabled": true,
  "lan_ws_enabled": true,
  "bonjour_enabled": true,
  "lan_control": false,
  "native_file_send": true,
  "local_file_publish_v1": true
}
```

When `--auth-token` or `--lan-control` is active, the readiness object also includes `"auth_token"`. When `--app-id` is set, `control_ws_url` appends `?app_id=<encoded>`.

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
| **iOS** | `ConnektClient.start { $0.appId = "app-a" }` | Use separate `ConnektClient { $0.appId = "app-b" }`, or re-register listeners after `ConnektClient.start` switches `appId`. |
| **Browser** | `await ConnektClient.connect({ appId: "app-a", lan: { url } })` | Call `await ConnektClient.connect({ appId, lan: { url } })` once for each Hub, using its own address and app ID. |
| **Node / Python** | `await ConnektHub.create({ appId })` / `ConnektHub.create(app_id=...)` | Create one Hub per product. |
| **Rust** | `ConnektHub::configure().with_app_id("app-a")` | One `ConnektHub` per `app_id`. |
| **Raw HTTP / WS** | Append `?app_id=app-a` | `/api/v1/health` works without `?app_id=` to inspect the Hub's scope. |

Anyone can read the app ID. A [Bearer token](#_4-access-control-cors-shutdown) restricts access to the Control API. Web Clients on `/ws` do not use that token.

## 2. HTTP REST API

Send text as `"utf8"` (default) or set `payload_encoding` to `"base64"` for binary data. Check `payload_encoding` when reading a reply. The decoded payload limit is 16 MiB. Use streams or the [File API](/file-transfer) for larger payloads.

### `GET /api/v1/health`

```json
{
  "app_id": "",
  "status": "ok",
  "version": "0.4.0",
  "uptime_ms": 48210,
  "transports": {
    "aoa": { "enabled": true },
    "adb": { "enabled": true, "reverse_port": 19527 },
    "usbmux": { "enabled": true, "port_range": [19530, 19539] },
    "lan_ws": {
      "paired_enabled": true,
      "pairing_hub_id": "a94a8fe5ccb19ba61c4c0873d391e987982fbbd3a94a8fe5ccb19ba61c4c0873",
      "paired_urls": ["wss://192.168.1.10:54322/ws"],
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

Use `paired_urls` for encrypted pinned-TLS mobile Clients and `lan_urls` (present when unpaired LAN is enabled) for browsers or `optional`-mode Clients on the same network.

### `GET /api/v1/peers`

Choose a `peer_id` with at least one entry in `transports`. An empty list means the app is reconnecting during its grace window. Each peer includes a live `connection` snapshot with per-path health and directional metrics in `connection.paths`.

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
      "sdk_version": "0.4.0",
      "transports": ["adb", "lan"],
      "active_transport": "adb",
      "connected_at_ms": 1764759600000,
      "connection": {
        "status": "connected",
        "active": "adb",
        "standby": ["lan"],
        "blocked": [],
        "reason": "preferred_available",
        "paths": [
          {
            "transport": "adb",
            "group": "usb",
            "healthy": true,
            "rtt_ms": 2,
            "jitter_ms": 0,
            "tx_bytes_per_sec": 12500000,
            "rx_bytes_per_sec": 64000,
            "queued_bytes": 0
          },
          {
            "transport": "lan",
            "group": "lan",
            "healthy": true,
            "rtt_ms": 8,
            "jitter_ms": 2,
            "tx_bytes_per_sec": 8400000,
            "rx_bytes_per_sec": 32000,
            "queued_bytes": 0
          }
        ]
      }
    }
  ]
}
```

During recovery, `connection.status` is `"recovering"` and `connection.active` is `null`. See [connection policy](./guide/architecture.md#connection-policy).

### `POST /api/v1/send`

Set `dst` to one `peer_id`, a list of peer IDs, or `"*"` for all peers.

- **One recipient.** An offline target returns HTTP `404` with `PEER_OFFLINE`.
- **Multiple recipients or broadcast.** Check `delivered_count` even when `ok` is true. If both targets in `["a", "b"]` are offline, the Hub returns HTTP `200` with `delivered_count: 0`.

The count shows how many recipients the Hub queued a message for. Use `/request` when you need confirmation from the receiving app.

```json
{
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "cmd",
  "payload_encoding": "utf8",
  "payload": "{\"action\":\"refresh\"}"
}
```

Successful send (`200 OK`):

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

Successful reply (`200 OK`):

```json
{
  "ok": true,
  "src": "a1b2c3d4/com.demo.shop",
  "ch": "layout",
  "payload_encoding": "utf8",
  "payload": "{\"root\":\"DecorView\"}"
}
```

No handler (`200 OK`, `ok: false`):

```json
{
  "ok": false,
  "ch": "layout",
  "err_code": "NO_HANDLER",
  "err_msg": "no request handler registered for channel 'layout'"
}
```

### Android USB accessory selection

- `GET /api/v1/android-usb` returns `{"devices": [...]}` with each candidate's `id`, `name`, `port`, `vendorId`, `productId`, `accessory` and `adbInterface`.
- `POST /api/v1/android-usb` accepts `{"id": "<selected ID>"}` and returns `{"mode": "aoa"}` or `{"mode": "adb"}`.

These calls use the same Control authorization and `app_id` rules as `/api/v1/peers`. Allow up to 150 seconds for the AOA switch and Android's permission dialog. See [Android USB guide](./guide/android-usb.md).

### Pairing management and wireless pairing (loopback-only)

All pairing management endpoints require a local loopback connection (`127.0.0.1` or `::1`); non-loopback callers receive HTTP `403`.

- **`GET /api/v1/pairings`** — returns saved paired client IDs: `{"peers": ["a1b2c3d4/com.demo.shop"]}`.
- **`DELETE /api/v1/pairings/{peer_id}`** — revokes one saved credential and closes that client's active wireless connections. Percent-encode the entire `peer_id` as one path segment (including `/`). Returns `{"forgotten": true}` if removed or `{"forgotten": false}` if not found.
- **`POST /api/v1/pairing/codes`** — creates a one-time 6-digit wireless pairing code and QR URI. Request body is optional (`ttl_ms` between 5,000 and 1,800,000, default 120,000; `max_uses` between 1 and 100, default 1):

```json
{
  "ttl_ms": 120000,
  "max_uses": 1
}
```

Response (`200 OK`):

```json
{
  "id": "pair-9f8e7d6c5b4a32109f8e7d6c5b4a3210",
  "code": "482915",
  "qr_payload": "connekt://pair?v=1&h=a94a8fe5ccb19ba61c4c0873d391e987982fbbd3a94a8fe5ccb19ba61c4c0873&s=0123456789abcdef0123456789abcdef&u=wss%3A%2F%2F192.168.1.10%3A54322%2Fws",
  "expires_at_ms": 1764759720000,
  "max_uses": 1
}
```

- **`DELETE /api/v1/pairing/codes/{id}`** — cancels an active pairing code. Returns `{"cancelled": true}` or `{"cancelled": false}`.
- **`POST /api/v1/pairing/requests/{id}/approve`** — approves a pending wireless approval request (received over the Control WebSocket) and issues a paired credential. Returns `{"ok": true}` or HTTP `404` if unknown/expired.
- **`POST /api/v1/pairing/requests/{id}/reject`** — rejects a pending wireless approval request. Returns `{"ok": true}` or HTTP `404`.

## 3. Control WebSocket (`WS /api/v1/control`)

Send actions and read events as JSON text messages. Use binary messages for raw stream data.

### Events from the Hub to your tool {#hub-→-client-events}

**Connected apps.** The Hub pushes `peer_list` immediately on connect (and after any broadcast lag). `native_file_receive` is `true` on loopback connections that can delegate verified file reception directly to the Hub. Apply `peer_online`, `peer_updated` and `peer_offline` events as they arrive.

```json
{
  "event": "peer_list",
  "native_file_receive": true,
  "peers": []
}
```

```json
{
  "event": "peer_offline",
  "peer_id": "a1b2c3d4/com.demo.shop"
}
```

**Message:**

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

**Request result.** Sent in response to `request` or `registration_status`, matched by `call_id`.

```json
{
  "event": "request_result",
  "call_id": "c-1001",
  "ok": true,
  "payload_encoding": "utf8",
  "payload": "{\"root\":\"DecorView\"}"
}
```

**Traffic.** Set `include_traffic` to `true` when subscribing to observe routed traffic metadata.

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

**Incoming raw stream.** Match each `stream_close` with its `stream_open` using `stream_id`. Binary chunks arrive as WebSocket Binary frames prefixed with `[4-byte BE stream_id]`.

```json
{
  "event": "stream_open",
  "stream_id": 1073741826,
  "src": "a1b2c3d4/com.demo.shop",
  "ch": "media",
  "meta": { "codec": "h264" }
}
```

```json
{
  "event": "stream_close",
  "stream_id": 1073741826,
  "ok": false,
  "err_code": "STREAM_REJECTED",
  "err_msg": "unsupported codec"
}
```

**Wireless pairing events (loopback-only).** Emitted after sending `register_pairing_requests`:

```json
{
  "event": "pairing_requests_status",
  "call_id": "pair-sub-1",
  "ok": true
}
```

```json
{
  "event": "pairing_request",
  "request": {
    "id": "req-0123456789abcdef0123456789abcdef",
    "peer_id": "a1b2c3d4/com.demo.shop",
    "device_id": "dev-9f8e7d6c",
    "package_name": "com.demo.shop",
    "app_name": "Demo Shop",
    "process_name": "com.demo.shop",
    "platform": "android",
    "model": "Pixel 9",
    "verification_code": "135434",
    "expires_at_ms": 1764759672000
  }
}
```

**Native file transfer events (loopback-only).** Emitted for delegated outbound (`file_progress`, `file_send_result`) and inbound (`file_offer`, `file_receive_progress`, `file_receive_result`) transfers:

```json
{
  "event": "file_progress",
  "call_id": "f-1",
  "peer_id": "a1b2c3d4/com.demo.shop",
  "stage": "sending",
  "bytes": 4194304,
  "total_bytes": 16777216,
  "resumed_bytes": 1048576,
  "by_path": {
    "usb": { "bytes": 2097152, "bytes_per_sec": 32000000 },
    "lan": { "bytes": 1048576, "bytes_per_sec": 14000000 }
  },
  "segments": [
    { "start": 0, "end": 1048576, "transport": "resumed", "state": "resumed" },
    { "start": 1048576, "end": 3145728, "transport": "usb", "state": "done" },
    { "start": 3145728, "end": 4194304, "transport": "lan", "state": "done" }
  ]
}
```

```json
{
  "event": "file_send_result",
  "call_id": "f-1",
  "ok": true,
  "receipt": {
    "id": "9f8e7d6c5b4a32109f8e7d6c5b4a3210",
    "name": "poster.png",
    "size": 16777216,
    "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
  }
}
```

```json
{
  "event": "file_offer",
  "call_id": "0",
  "ch": "assets",
  "src": "a1b2c3d4/com.demo.shop",
  "id": "9f8e7d6c5b4a32109f8e7d6c5b4a3210",
  "name": "photo.png",
  "size": 204800,
  "mime": "image/png",
  "meta": { "projectId": "10086" }
}
```

`file_receive_progress` uses the same payload schema as `file_progress` (`total_bytes` is omitted when unknown). `file_receive_result` uses the same schema as `file_send_result`. On error (`ok: false`), `err_code` carries one of the unified codes (`STREAM_REJECTED`, `STREAM_CANCELLED`, `QUEUE_FULL`, `CONFIRMATION_UNKNOWN`, `PERMISSION_DENIED`, `INSUFFICIENT_STORAGE`, `DESTINATION_UNAVAILABLE`, `STORAGE_UNSUPPORTED`, `FILE_ERROR`, `PEER_OFFLINE`, `TIMEOUT`, `INVALID_REQUEST`, `FORBIDDEN`, `INTERNAL_ERROR`).

**Registration error.** Another control connection already handles requests or streams on this channel.

```json
{
  "event": "error",
  "err_code": "INVALID_REQUEST",
  "err_msg": "Request channel already registered: echo",
  "conflicting_requests": ["echo"]
}
```

### Actions from your tool to the Hub {#client-→-hub-actions}

#### 1) `subscribe`, `request_channels` & `registration_status`

List the channels you want to monitor in `channels` (empty means all channels). Include the full list of channels you want to answer in `request_channels` on each subscription. Omitting it or sending `[]` means you only listen; a message filter by itself never claims a request.

```json
{
  "action": "subscribe",
  "channels": ["echo"],
  "peers": [],
  "request_channels": ["echo"],
  "include_traffic": false
}
```

Only one control connection can answer requests on a channel at a time. Check `conflicting_requests` if registration fails. Send `request_channels: []` to release all your request channels.

To verify that this control socket owns a `"request"` or `"stream"` registration after earlier actions, send `registration_status`:

```json
{
  "action": "registration_status",
  "call_id": "reg-1",
  "ch": "echo",
  "kind": "request"
}
```

The Hub replies with a `request_result` event for `call_id` (`ok: true` when owned, or `ok: false` with `err_code: "NO_HANDLER"`).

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

Match the `request_result` event to your `call_id` and check `ok`. To answer an incoming `request`, send `respond` with its `req_id` and use the sender's `src` as `dst`.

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

#### 4) Raw streams (`register_stream`, `stream_open`, binary chunks, `stream_close`)

To receive raw streams, send `{"action":"register_stream","ch":"media"}`. Only one control connection can receive streams on each channel. Use `{"action":"unregister_stream","ch":"media"}` when finished.

To open an outbound stream, choose a nonzero **odd** 32-bit unsigned `stream_id`, such as `1`, `3` or `5`. The Hub opens incoming streams with **even** IDs in `0x40000000..=0x7ffffffe`. Use the ID the Hub supplied when cancelling or rejecting an incoming stream. See [stream IDs and direction](/protocol#stream-ids-and-direction).

```json
{
  "action": "stream_open",
  "stream_id": 1,
  "dst": ["d1/appA", "d2/appB"],
  "ch": "media",
  "meta": { "codec": "h264" }
}
```

Start each binary message with the four-byte `stream_id` (big-endian), followed by raw payload bytes. Send `stream_close` with `ok: true` to finish or `ok: false` to abort or reject a stream.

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
  "err_msg": "unsupported codec"
}
```

#### 5) Native file transfers (loopback-only)

Loopback Control WebSocket clients (such as `@connekt/hub` and Python `connekt-hub`) can delegate verified file transfers directly to the Hub's native Rust file engine for multipath USB + Wi-Fi aggregation, automatic resume checkpoints and atomic no-clobber publication. Non-loopback clients receive `FORBIDDEN`.

**Outbound (`file_send`, `file_cancel`):**

```json
{
  "action": "file_send",
  "call_id": "f-1",
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "assets",
  "path": "/abs/path/to/poster.png",
  "meta": { "projectId": "10086" },
  "timeout_ms": 30000,
  "max_bytes_per_sec": 20971520
}
```

Optional fields on `file_send` are `id`, `name`, `mime`, `meta`, `timeout_ms` (default `30000`), and `max_bytes_per_sec` (`0` or omitted = unlimited). Cancel an active transfer with:

```json
{
  "action": "file_cancel",
  "call_id": "f-1"
}
```

**Inbound (`native_file_receive`, `file_decide`, `file_receive_cancel`):**

Register the internal file channel (`__connekt.file.v1/<channel>`) in both `subscribe.request_channels` and `register_stream` with `"native_file_receive": true`:

```json
{
  "action": "register_stream",
  "ch": "__connekt.file.v1/assets",
  "native_file_receive": true
}
```

When a `file_offer` arrives, reply with `file_decide`. Pass an absolute `directory` to accept and save (with optional `name`, `max_bytes` and `progress` defaulting to `true`), or omit `directory` and pass `reason` to reject:

```json
{
  "action": "file_decide",
  "call_id": "0",
  "directory": "/abs/path/to/inbox",
  "max_bytes": 20971520,
  "progress": true
}
```

Cancel an in-progress native receive with `{"action":"file_receive_cancel","call_id":"0"}`.

#### 6) Wireless pairing approvals (loopback-only)

Subscribe to inbound approval pairing requests, decide on each `pairing_request`, and unsubscribe when finished:

```json
{
  "action": "register_pairing_requests",
  "call_id": "pair-sub-1"
}
```

```json
{
  "action": "respond_pairing_request",
  "id": "req-0123456789abcdef0123456789abcdef",
  "approve": true
}
```

Send `{"action":"unregister_pairing_requests"}` to stop listening.

## 4. Access control, CORS & shutdown

| Flag | Environment variable | Effect |
| :--- | :--- | :--- |
| `--lan-control` | `CONNEKT_LAN_CONTROL` | Allows remote control on the local network and requires a Bearer token. If you omit `--auth-token`, the Hub prints a generated token at startup. |
| `--auth-token <token>` | `CONNEKT_AUTH_TOKEN` | Requires the token even on the Hub computer. |
| `--allow-origin <url>` | `CONNEKT_ALLOW_ORIGIN` | Allows a browser app from this origin. Repeat the flag for more origins. |

Only `--lan-control` enables remote control (pairing management and native file transfer actions remain loopback-only). Pass `Authorization: Bearer <token>` with HTTP calls. A browser-based control panel uses `/api/v1/control?token=<token>`. Web Clients connecting to `/ws` do not need the control token.

If a browser gets HTTP `403`, open the page over HTTP instead of `file://` and check the allowed origins. Press Ctrl+C in the terminal to stop the Hub.
