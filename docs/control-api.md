# PC Control API (v1)

Local **HTTP REST + WebSocket Control API** exposed by `connekt-hub` for desktop tools, scripts, and managed Sidecars.

## 1. Quick reference

| Route | Default URL | Access (default) |
| :--- | :--- | :--- |
| Health | `GET http://127.0.0.1:9527/api/v1/health` | Loopback only |
| Peers | `GET http://127.0.0.1:9527/api/v1/peers` | Loopback only |
| Send | `POST http://127.0.0.1:9527/api/v1/send` | Loopback only |
| Request | `POST http://127.0.0.1:9527/api/v1/request` | Loopback only |
| Control WS | `WS ws://127.0.0.1:9527/api/v1/control` | Loopback only |
| Web Debugger | `http://127.0.0.1:9527/` (full build) | Loopback only |
| Device WS / H5 / SDK | `/ws`, `/m`, `/sdk/connekt-peer.js` | Open on LAN |

```bash
curl -s http://127.0.0.1:9527/api/v1/peers
curl -s -X POST http://127.0.0.1:9527/api/v1/request \
  -H 'Content-Type: application/json' \
  -d '{"dst":"web:abc123","ch":"echo","payload":"ping","timeout_ms":5000}'
```

### HTTP status vs. business `ok`

Always check **both** HTTP status and JSON `"ok"` — remote errors like `NO_HANDLER` return **HTTP `200`** with `"ok": false`:

| Outcome | HTTP | Body (`ok` / `err_code`) |
| :--- | :---: | :--- |
| Success | `200` | `ok: true` (`delivered_count` on `/send`, `payload` on `/request`) |
| Missing remote handler / handler threw | **`200`** | **`ok: false`**, `NO_HANDLER` or `HANDLER_ERROR` |
| Bad input or `"*"` on `/request` | `400` | `ok: false`, `INVALID_REQUEST` |
| Missing/bad Bearer token | `401` | `ok: false`, `UNAUTHORIZED` (`WWW-Authenticate: Bearer`) |
| Non-loopback without `--lan-control`, or bad `Origin` | `403` | `ok: false`, `FORBIDDEN` (plain text on `/`) |
| Target `peer_id` offline (or passed `device_id`) | `404` | `ok: false`, `PEER_OFFLINE` |
| Wrong `?app_id=` for named Hub | `409` | `err_code: "APP_ID_MISMATCH"` + header `x-connekt-error` |
| Request or single-target queue timeout | `504` | `ok: false`, `TIMEOUT` |

## Separate products

Run isolated Hubs for different products with `--app-id`. Without `--listen`, a named Hub binds an ephemeral port (`0.0.0.0:0`) and derives matching USB ports from `app_id` (see [Wire Protocol §3.2](./protocol.md#_3-2-app-isolation-lifecycle-app-id)).

```bash
connekt-hub --app-id app-a --ready-json
connekt-hub --app-id app-b --ready-json
```

| Client | Single group | Multiple Hubs / switch group |
| :--- | :--- | :--- |
| **Android** | `Connekt.init(ctx) { appId = "app-a" }` | Use `ConnektClient.create(ctx, ConnektConfig(appId = "app-b")).start()` (re-init throws `IllegalStateException`). |
| **iOS** | `Connekt.start { $0.appId = "app-a" }` | Use separate `ConnektClient(config:)`, or re-register listeners after `Connekt.start` switches `appId`. |
| **Browser** | `Connekt.connect({ appId: "app-a", url })` or `/m?app_id=app-a` | Create a separate `new ConnektPeer({ appId })` per group (a bound peer cannot switch `appId`). |
| **Node / Python** | `ConnektClient.connect({ appId, baseUrl })` / `ConnektClient(url, app_id=...)` | One client per Hub URL / `app_id`. |
| **Rust** | `ConnektHub::builder().with_app_id("app-a")` | One `ConnektHub` per `app_id`. |
| **Raw HTTP / WS** | Append `?app_id=app-a` | `/api/v1/health` works without `?app_id=` to inspect the Hub's scope. |

`app_id` is a public routing scope, not authentication.

## 2. HTTP REST API

Payloads accept `payload_encoding`: `"utf8"` (default) or `"base64"` (auto-used when escaped text would exceed the 32 MiB Control envelope). Max decoded payload is `16 MiB`.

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

When bound to loopback or `--no-lan-ws`, `--ready-json` outputs `"lan_urls": []`, while `/api/v1/health` **omits** `lan_urls`.

### `GET /api/v1/peers`

Returns both online (`transports` non-empty) and reconnecting (`transports: []`, `active_transport` may retain prior value) peers. Filter by non-empty `transports`.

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

`dst` accepts one `peer_id`, a list `["a", "b"]`, or `"*"`.

```json
{
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "cmd",
  "payload_encoding": "utf8",
  "payload": "{\"action\":\"refresh\"}"
}
```

Response (`200 OK`):

```json
{
  "ok": true,
  "delivered_count": 1
}
```

### `POST /api/v1/request`

```json
{
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "layout",
  "payload_encoding": "utf8",
  "payload": "{\"cmd\":\"dump_tree\"}",
  "timeout_ms": 5000
}
```

Success (`200 OK`):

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

## 3. Control WebSocket (`WS /api/v1/control`)

JSON text frames carry control actions/events; WebSocket **Binary frames** carry stream chunks (`[4B BE stream_id][raw bytes]`).

### Hub → Client events

- **Topology**: `peer_list` (full snapshot; includes `"app_id"` on named Hubs), `peer_online`, `peer_updated`, `peer_offline`. Replace local cache on every `peer_list`.

```json
{
  "event": "peer_list",
  "app_id": "demo",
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

```json
{
  "event": "peer_offline",
  "peer_id": "a1b2c3d4/com.demo.shop"
}
```

- **Message**:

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

- **Inbound Request** (delivered only to the single Control client that owns `ch` via `request_channels`; missing owner returns `NO_HANDLER`, full queue returns `INTERNAL_ERROR`):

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

- **Traffic** (when `include_traffic: true`):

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

- **Inbound stream open & close** (Hub assigns even IDs `0x40000000..=0x7ffffffe`):

```json
{
  "event": "stream_open",
  "stream_id": 1073741826,
  "src": "a1b2c3d4/com.demo.shop",
  "ch": "files",
  "meta": { "name": "dump.hprof" }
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

- **Error** (including `request_channels` conflict):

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

On named Hubs (`--app-id`), subscribing to `channels` alone does **not** deliver requests — declare owned request channels in `request_channels` (pass `[]` for observer-only clients):

```json
{
  "action": "subscribe",
  "channels": ["echo"],
  "peers": [],
  "request_channels": ["echo"]
}
```

- **Exclusive ownership**: Only one Control connection owns a request channel at a time. Conflicts return `error` with `conflicting_requests`, while non-conflicting channels in the same message still register. Once the owner disconnects or drops the channel, another client can claim it.
- **Preservation**: Omitting `request_channels` on a later `subscribe` keeps current ownership; `[]` releases all owned request channels. `channels` and `peers` filters still apply.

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

WS `send` emits **no** success ack or `delivered_count` (only an `error` event on failure).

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

Hub replies with `{"event":"request_result","call_id":"c-1001","ok":true,...}`. To answer an inbound `request`, echo its `req_id` on the same WebSocket:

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

Register inbound stream channels exclusively with `{"action":"register_stream","ch":"files"}` (remove with `unregister_stream`). Open uploads with a nonzero odd `stream_id` and `"strict_stream_ids": true`:

```json
{
  "action": "stream_open",
  "strict_stream_ids": true,
  "stream_id": 1,
  "dst": ["d1/appA", "d2/appB"],
  "ch": "files",
  "meta": { "mime": "image/png" }
}
```

Send chunks as Binary frames `[4B BE stream_id][raw bytes]`. Close cleanly (`ok: true`) or abort/reject (`ok: false`):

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

Uploads buffer up to 16 chunks per stream within a shared `4 MiB` allowance per Control WS; use a separate Control connection if latency-sensitive requests run alongside heavy uploads.

## 4. Access control, CORS & shutdown

| Flag (Env var) | Behavior | Enables LAN Control? |
| :--- | :--- | :---: |
| `--lan-control` (`CONNEKT_LAN_CONTROL`) | Allows non-loopback Control access with mandatory Bearer auth (auto-generates a 256-bit token if `--auth-token` omitted; printed in logs & `--ready-json`, never `/health`). | **Yes** |
| `--auth-token <tok>` (`CONNEKT_AUTH_TOKEN`) | Requires Bearer auth on **all** Control requests including loopback. | **No** |
| `--allow-origin <url>` (`CONNEKT_ALLOW_ORIGIN`) | Adds allowed browser CORS / Control WS origins (repeatable; comma-separated in env). | **No** |

- **Credentials**: Pass `Authorization: Bearer <token>` (or `?token=` on `/` and `/api/v1/control` in browsers).
- **Origin policy**: Allows absent `Origin` (CLI/SDKs), exact loopback origins, `--allow-origin`, and same-`Host` origins when `--lan-control` is on. Rejects `Origin: null` (e.g. `file://`) and spoofed hostnames with `403`.
- **Shutdown**: On `SIGINT` / `SIGTERM`, `connekt-hub` stops accepting traffic and waits up to a bounded `2s` cleanup timeout to remove owned ADB tunnels and reap Bonjour children.
