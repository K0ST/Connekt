# PC Control API Specification (v1)

> This document specifies the local **HTTP REST + WebSocket Control API** exposed by `connekt-hub`. Any desktop application or tool (Electron, Node.js, TypeScript, Python, Go, Swift, Flutter Desktop, CLI harnesses) can connect to a running Hub or spawn `connekt-hub` as a managed **Sidecar** through this interface.

---

## 1. Quick reference

### Default endpoints (`connekt-hub`)

| Route | Default URL | Audience |
| :--- | :--- | :--- |
| Health & transports | `GET http://127.0.0.1:9527/api/v1/health` | Control (loopback by default) |
| Peer list | `GET http://127.0.0.1:9527/api/v1/peers` | Control (loopback by default) |
| Unidirectional send | `POST http://127.0.0.1:9527/api/v1/send` | Control (loopback by default) |
| Request / response | `POST http://127.0.0.1:9527/api/v1/request` | Control (loopback by default) |
| Real-time Control WS | `WS ws://127.0.0.1:9527/api/v1/control` | Control (loopback by default) |
| Embedded Web Debugger (full build) | `http://127.0.0.1:9527/` | Control (loopback by default) |
| Mobile H5 Companion (full build) | `http://127.0.0.1:9527/m` | Device-facing (LAN open) |
| Device WebSocket | `ws://<host>:9527/ws` | Device-facing (LAN open) |
| Browser Peer SDK module | `http://<host>:9527/sdk/connekt-peer.js` | Device-facing (LAN open) |

### Minimal request example

```bash
# 1. Inspect online peers (filter non-empty transports)
curl -s http://127.0.0.1:9527/api/v1/peers

# 2. Send an echo request to one peer_id
curl -s -X POST http://127.0.0.1:9527/api/v1/request \
  -H 'Content-Type: application/json' \
  -d '{"dst":"web:abc123","ch":"echo","payload":"ping","timeout_ms":5000}'
```

### HTTP status vs. business outcome (`ok`)

Always check **both** the HTTP status code and the JSON `"ok"` field — a remote application error such as `NO_HANDLER` returns **HTTP `200`** with `"ok": false`:

| Scenario | HTTP status | JSON body (`ok` / `err_code`) | Notes |
| :--- | :---: | :--- | :--- |
| Request or send succeeded | `200` | `ok: true` | `/send` returns `delivered_count`; `/request` returns `payload`. |
| Target online, no handler / handler threw | **`200`** | **`ok: false`**, `NO_HANDLER` or `HANDLER_ERROR` | Check `ok` even on HTTP `200`. |
| Malformed payload, invalid encoding, or invalid target (`"*"` on `/request`) | `400` | `ok: false`, `INVALID_REQUEST` | Rejected before routing. |
| Missing or wrong Bearer token | `401` | `ok: false`, `UNAUTHORIZED` | Includes `WWW-Authenticate: Bearer`. |
| Non-loopback client without `--lan-control`, or disallowed `Origin` | `403` | `ok: false`, `FORBIDDEN` | Plain text on `/`; JSON on `/api/*`. |
| Target `peer_id` not connected | `404` | `ok: false`, `PEER_OFFLINE` | Also returned if you pass `device_id` instead of `peer_id`. |
| Wrong or missing `?app_id=` for a named Hub | `409` | `err_code: "APP_ID_MISMATCH"` | Also sets response header `x-connekt-error: APP_ID_MISMATCH`. |
| Request deadline or single-target send queue timeout expired | `504` | `ok: false`, `TIMEOUT` | Remote side may still have executed the action. |

---

## Separate products

::: info Version notice
`app_id` isolation requires a Hub and SDKs from the current **`main` source checkout**. The `v0.1.0` tag predates this feature.
:::

The default Hub has an empty `app_id` and accepts clients with no `app_id`. To isolate different products on the same machine or LAN, assign each product a distinct `app_id`.

### Starting two isolated Hubs (end-to-end)

When `--listen` is omitted, a named Hub binds an available port automatically (`0.0.0.0:0`) and derives matching non-overlapping USB ports from `app_id` (see [Wire Protocol §3.2](./protocol.md#_3-2-app-isolation-lifecycle-app-id)):

```bash
# Terminal 1 — Product A
connekt-hub --app-id app-a --ready-json
# -> {"http_url":"http://127.0.0.1:<portA>","device_ws_url":"ws://127.0.0.1:<portA>/ws",...}

# Terminal 2 — Product B
connekt-hub --app-id app-b --ready-json
# -> {"http_url":"http://127.0.0.1:<portB>","device_ws_url":"ws://127.0.0.1:<portB>/ws",...}
```

### Configuring clients & switching groups by platform

| Client | Single-group setup | Multiple Hubs / switching groups |
| :--- | :--- | :--- |
| **Android** | `Connekt.init(context) { appId = "app-a" }` | Once explicitly initialized, calling `Connekt.init` with a different `appId` throws `IllegalStateException`. Create an independent `ConnektClient.create(context, ConnektConfig(appId = "app-b"))` and call `.start()` / `.stop()`. |
| **iOS / macOS** | `Connekt.start { $0.appId = "app-a" }` | Create separate `ConnektClient(config:)` instances and call `start()` / `stop()`. Calling `Connekt.start` with a different `appId` retires the old singleton client — re-register all channel handles and observers afterward. |
| **Browser / H5** | `Connekt.connect({ appId: "app-a", url })` (or `/m?app_id=app-a`) | A connected `ConnektPeer` cannot switch `appId` even after `disconnect()` (`APP_ID_MISMATCH`). Instantiate a separate `new ConnektPeer({ appId: "app-b" })` per group. |
| **Node.js** | `ConnektClient.connect({ appId: "app-a", baseUrl })` | Create one `ConnektClient` per Hub URL / `appId`. |
| **Python** | `ConnektClient(base_url, app_id="app-a")` | Create one `ConnektClient` per Hub URL / `app_id`. |
| **Embedded Rust** | `ConnektHub::builder().with_app_id("app-a")` | Start separate `ConnektHub` instances with distinct `with_app_id(...)` values. |
| **Raw HTTP / WS** | Append `?app_id=app-a` to `/api/v1/peers`, `/send`, `/request`, and `/control` | `/api/v1/health` works without `?app_id=` to discover the Hub's `app_id` (passing a wrong `?app_id=` still returns `409`). |

Even if peers on Hub A and Hub B use the exact same `peer_id`, traffic never crosses between them, and mismatched `?app_id=` requests fail with HTTP `409` (`APP_ID_MISMATCH`). `app_id` is a public routing scope, not cryptographic authentication.

---

## 2. HTTP REST API

> **Payload encoding & limits**: JSON endpoints accept `payload_encoding`:
> - `"utf8"` (default) — UTF-8 text or JSON strings.
> - `"base64"` — Arbitrary binary data. The Hub also falls back to `"base64"` when escaped JSON text would exceed the 32 MiB Control message limit.
>
> Decoded payloads are capped at `16 MiB` (`16_777_216` bytes) per frame across HTTP REST and Control WebSocket endpoints.

### 2.1 Health & transport status

`GET /api/v1/health`

```json
{
  "app_id": "",
  "status": "ok",
  "version": "0.1.0",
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

- `online_peers` counts peers with at least one active transport; `reconnecting_peers` counts reliable sessions paused inside their offline grace window (`transports: []`).
- When a Hub is bound to loopback (`127.0.0.1` or `[::1]`) or `--no-lan-ws` is set, `--ready-json` prints `"lan_urls": []`, whereas `/api/v1/health` **omits** the `lan_urls` key when empty (`skip_serializing_if = "Vec::is_empty"`).

### 2.2 List registered peers

`GET /api/v1/peers`

Returns HTTP snapshots of all registered peers — including both currently online peers (`transports` non-empty) and reliable peers temporarily waiting to reconnect (`transports: []`, where `active_transport` may still retain its previous transport name). Filter by `peer.transports.length > 0` before treating a peer as immediately reachable.

*(The peer object schema matches the wire protocol's `PEER_LIST` message; here it is served over HTTP with optional `?app_id=` enforcement.)*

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
      "sdk_version": "0.1.0",
      "transports": ["adb", "lan"],
      "active_transport": "adb",
      "connected_at_ms": 1764759600000
    }
  ]
}
```

### 2.3 Send unidirectional message (`send`)

`POST /api/v1/send`

```json
{
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "cmd",
  "payload_encoding": "utf8",
  "payload": "{\"action\":\"refresh\"}"
}
```

`dst` accepts a single `peer_id`, a string array `["peerA", "peerB"]`, or `"*"` (broadcast to all online peers).

**Response (`200 OK`)**:

```json
{
  "ok": true,
  "delivered_count": 1
}
```

`delivered_count` counts peer queues that accepted the message at the Hub (not remote processing completion). Single-target missing peers return HTTP `404` (`PEER_OFFLINE`), and single-target full-queue timeouts return HTTP `504` (`TIMEOUT`). For multicast/broadcast, check `delivered_count` for partial acceptance.

### 2.4 Request / response (`request`)

`POST /api/v1/request`

```json
{
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "layout",
  "payload_encoding": "utf8",
  "payload": "{\"cmd\":\"dump_tree\"}",
  "timeout_ms": 5000
}
```

**Success (`200 OK`)**:

```json
{
  "ok": true,
  "src": "a1b2c3d4/com.demo.shop",
  "ch": "layout",
  "payload_encoding": "utf8",
  "payload": "{\"root\":\"DecorView\",\"children\":[]}"
}
```

**Remote handler missing (`200 OK` with `ok: false`)**:

```json
{
  "ok": false,
  "ch": "layout",
  "err_code": "NO_HANDLER",
  "err_msg": "no request handler registered for channel 'layout'"
}
```

**Timeout (`504 Gateway Timeout`)**:

```json
{
  "ok": false,
  "ch": "layout",
  "err_code": "TIMEOUT",
  "err_msg": "operation timed out after 5000ms"
}
```

---

## 3. Real-Time Control WebSocket (`WS /api/v1/control`)

Use `/api/v1/control` (append `?app_id=<id>` for named Hubs) for inbound messages, peer lifecycle events, handling peer-initiated requests, and zero-Base64 binary streaming (control actions/events use JSON text frames; stream chunks use raw WebSocket **Binary frames**).

### 3.1 Hub → Control Client (Events)

#### 1) Peer topology events

Replace your local peer cache on every `peer_list` snapshot (sent immediately after connect and again if events lag). On a named Hub (`--app-id`), `peer_list` includes `"app_id"`; on the default unscoped Hub, `"app_id"` is omitted.

Initial snapshot on a named Hub:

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
      "sdk_version": "0.1.0",
      "transports": ["adb", "lan"],
      "active_transport": "adb",
      "connected_at_ms": 1764759600000
    }
  ]
}
```

Incremental topology updates (`peer_online`, `peer_updated`, `peer_offline`):

```json
{
  "event": "peer_online",
  "peer": {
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
    "sdk_version": "0.1.0",
    "transports": ["adb"],
    "active_transport": "adb",
    "connected_at_ms": 1764759600000
  }
}
```

```json
{
  "event": "peer_updated",
  "peer": {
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
    "sdk_version": "0.1.0",
    "transports": [],
    "active_transport": "adb",
    "connected_at_ms": 1764759600000
  }
}
```

```json
{
  "event": "peer_offline",
  "peer_id": "a1b2c3d4/com.demo.shop"
}
```

#### 2) Inbound message (`DATA`)

```json
{
  "event": "message",
  "src": "a1b2c3d4/com.demo.shop",
  "dst": "pc",
  "ch": "network",
  "payload_encoding": "utf8",
  "payload": "{\"url\":\"https://api.example.com/user\",\"status\":200}",
  "ts_ms": 1764759612345
}
```

#### 3) Inbound request (`REQ`)

A Control connection receives peer requests **only** if it owns the channel via `request_channels` in `subscribe` (or on an unscoped default Hub when acting as a legacy client that never sent `request_channels`). Each request is routed to **at most one** Control connection. If no matching Control client owns the channel (or its `channels` / `peers` filter excludes the request), the sender receives `NO_HANDLER`. If the owner's outbound queue is full, the sender immediately receives `INTERNAL_ERROR`.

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

The Hub allocates a fresh control-scoped `req_id` for each forwarded request. Echo that `req_id` in `respond` on the same Control WebSocket with the original `src` as `dst` and the same `ch`. The Hub maps the first valid reply back to the originating device session and ignores duplicate or late replies.

#### 4) Routing traffic telemetry (opt-in via `include_traffic: true`)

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

`kind` is `"data"`, `"req"`, `"resp"`, or `"stream"`. For peer broadcasts and multicast messages, `dsts` lists recipients whose Hub queues accepted the frame. Queue acceptance does not confirm the remote app finished processing.

#### 5) Binary stream lifecycle (`stream_open` / Binary Chunks / `stream_close`)

- Choose a unique nonzero odd `stream_id` for each upload (`1, 3, 5, ...`). For downloads, reuse the exact even ID assigned by the Hub (`0x40000000` through `0x7ffffffe`).
- **Inbound stream open** (after registering with `register_stream`):

```json
{
  "event": "stream_open",
  "stream_id": 1073741826,
  "src": "a1b2c3d4/com.demo.shop",
  "ch": "files",
  "meta": { "name": "dump.hprof", "mime": "application/octet-stream" }
}
```

- **Inbound chunk (WebSocket Binary Frame — zero Base64 / zero JSON)**:

```text
[ 4-byte Big-Endian stream_id (u32) ][ raw chunk payload bytes ]
```

- **Stream close / reject / cancel**:

```json
{
  "event": "stream_close",
  "stream_id": 1073741826,
  "ok": false,
  "err_code": "STREAM_REJECTED",
  "err_msg": "video/mp4 rejected by policy"
}
```

#### 6) Control error event (`error`)

Returned when a Control action fails (for example, invalid `send` payload, `request_channels` conflict, or `register_stream` conflict):

```json
{
  "event": "error",
  "err_code": "INVALID_REQUEST",
  "err_msg": "Request channel already registered: echo",
  "conflicting_requests": ["echo"]
}
```

### 3.2 Control Client → Hub (Actions)

#### 1) Subscribe, filter & register request ownership (`subscribe`)

Subscribing to message channels (`channels`) does **not** automatically grant request-handling ownership on a named Hub (`--app-id`). Explicitly declare which channels this Control connection answers via `request_channels`:

- **Request handler client** (claims `"echo"` requests and observes `"echo"` messages):

```json
{
  "action": "subscribe",
  "channels": ["echo"],
  "peers": [],
  "request_channels": ["echo"]
}
```

- **Observer-only client** (monitors messages/traffic without claiming any request channels):

```json
{
  "action": "subscribe",
  "channels": ["network", "log"],
  "peers": [],
  "request_channels": [],
  "include_traffic": true
}
```

**`request_channels` ownership rules**:
1. **Named Hubs (`--app-id`)**: New Control connections start with `request_channels: []`. Subscribing with only `"channels": ["echo"]` does **not** receive `"echo"` requests (senders get `NO_HANDLER`).
2. **Default unscoped Hub**: Preserves compatibility for legacy Control clients that never send `request_channels`, while still honoring explicit `request_channels` arrays when provided.
3. **Preserving previous ownership**: Omitting `request_channels` in a subsequent `subscribe` keeps the connection's previously registered `request_channels` unchanged. Send `"request_channels": []` to release all owned request channels.
4. **Exclusive ownership & partial conflict**: Only one Control connection can own a request channel at a time. If Client B requests `["echo", "other"]` while Client A owns `"echo"`, Client B still registers `"other"` and receives an `error` event with `err_code: "INVALID_REQUEST"` and `conflicting_requests: ["echo"]`. Once Client A disconnects or releases `"echo"`, Client B can subscribe and claim `"echo"`.
5. **Filters still apply**: `channels` (when non-empty) and `peers` (when non-empty) continue to filter which events and requests reach that Control connection.

#### 2) Send message (`send` — unicast, array, or `"*"`)

```json
{
  "action": "send",
  "dst": ["d1/appA", "d2/appB"],
  "ch": "cmd",
  "payload_encoding": "utf8",
  "payload": "hello"
}
```

::: note No success ack on WebSocket `send`
Unlike `POST /api/v1/send`, the WebSocket `send` action does **not** emit a success reply or `delivered_count`. The Hub only sends an `error` event if decoding or routing fails.
:::

#### 3) Initiate request (`request`)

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

The Hub replies with `request_result`:

```json
{
  "event": "request_result",
  "call_id": "c-1001",
  "ok": true,
  "payload_encoding": "utf8",
  "payload": "{\"root\":\"DecorView\"}"
}
```

#### 4) Respond to peer request (`respond`)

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

#### 5) Binary streams (`register_stream` / `stream_open` / Binary / `stream_close`)

- **Register inbound stream channel** (exclusive per channel; conflicts return an `error` event independently of `request_channels`):

```json
{
  "action": "register_stream",
  "ch": "files"
}
```

Unregister with `{"action": "unregister_stream", "ch": "files"}`.

- **Open an outbound stream**: choose a nonzero odd `stream_id` and set `"strict_stream_ids": true`. The Hub rejects `0` or even IDs in strict mode (legacy Control clients omitting the flag follow the compatibility rules in [Wire Protocol §3.3](./protocol.md#stream-ids-and-direction)).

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

- **Write chunks** via WebSocket **Binary Frame**: `[4-byte BE stream_id][raw bytes]` (recommended ≤ `64 KiB` per frame).
- **Finish an upload cleanly (`ok: true`)**:

```json
{
  "action": "stream_close",
  "stream_id": 1,
  "ok": true
}
```

- **Reject a download or abort an upload (`ok: false`)**:

```json
{
  "action": "stream_close",
  "stream_id": 1073741826,
  "ok": false,
  "err_code": "STREAM_REJECTED",
  "err_msg": "unsupported mime"
}
```

Each open upload writes chunks in order. The Hub buffers up to 16 chunks per stream within a shared `4 MiB` upload budget per Control connection; once full, reading further Control commands pauses until space frees up. Use a separate Control connection if latency-sensitive requests run alongside sustained uploads.

---

## 4. Official SDKs & minimal raw examples

::: tip Prefer the official SDKs
For production integrations, use [`@connekt/client`](/sdks/typescript) or [`connekt` (Python)](/sdks/python) instead of hand-rolling HTTP/WS frames. Both propagate Bearer auth, `?app_id=`, `request_channels`, and strict odd stream IDs automatically.
:::

### Raw Browser / Node WebSocket (request handler)

```ts
const ws = new WebSocket("ws://127.0.0.1:9527/api/v1/control");
ws.onopen = () => {
  ws.send(JSON.stringify({
    action: "subscribe",
    channels: ["echo"],
    peers: [],
    request_channels: ["echo"],
  }));
};
ws.onmessage = (e) => {
  const msg = JSON.parse(String(e.data));
  if (msg.event === "request" && msg.ch === "echo") {
    ws.send(JSON.stringify({
      action: "respond",
      req_id: msg.req_id,
      dst: msg.src,
      ch: msg.ch,
      ok: true,
      payload_encoding: msg.payload_encoding,
      payload: msg.payload,
    }));
  }
};
```

### Raw Python HTTP (filter online peers)

```python
import json, urllib.request

with urllib.request.urlopen("http://127.0.0.1:9527/api/v1/peers") as r:
    peers = json.loads(r.read())["peers"]
online = [p["peer_id"] for p in peers if p.get("transports")]
reconnecting = [p["peer_id"] for p in peers if not p.get("transports")]
print("Online:", online, "Reconnecting:", reconnecting)
```

---

## 5. Access control, authentication, CORS & shutdown

### CLI startup modes

```bash
# Default: listens on 0.0.0.0:9527 for LAN device /ws, Control routes loopback-only
connekt-hub --listen 0.0.0.0:9527 --adb-reverse-port 19527

# Allow remote LAN Control access (auto-generates a 256-bit Bearer token if --auth-token omitted)
connekt-hub --listen 0.0.0.0:9527 --lan-control

# Require an explicit Bearer token on ALL Control requests + allow a custom dashboard Origin
connekt-hub --listen 0.0.0.0:9527 --lan-control --auth-token "$CONNEKT_AUTH_TOKEN" \
  --allow-origin https://dashboard.example.local

# Sidecar mode: loopback-only ephemeral port + ready JSON on stdout
connekt-hub-headless --listen 127.0.0.1:0 --no-lan-ws --ready-json
```

A Hub bound to `127.0.0.1` or `[::1]` accepts local connections only, reports `"lan_urls": []` in `--ready-json` (omitted in `/api/v1/health`), and skips UDP/Bonjour announcements.

### Separating the three access flags

| Flag (Env var) | What it changes | Does it enable remote LAN Control? |
| :--- | :--- | :---: |
| `--lan-control` (`CONNEKT_LAN_CONTROL`) | Allows non-loopback clients to reach Control routes (`/`, `/api/v1/*`, `/api/v1/control`) with mandatory Bearer token auth (auto-generated 64-hex token if `--auth-token` is omitted; logged on startup and emitted in `--ready-json`, never in `/api/v1/health`). | **Yes** |
| `--auth-token <token>` (`CONNEKT_AUTH_TOKEN`) | Requires Bearer auth on **all** Control requests (including loopback). Must be non-empty with no whitespace. | **No** (alone, Control stays loopback-only) |
| `--allow-origin <origin>` (`CONNEKT_ALLOW_ORIGIN`) | Adds allowed `http(s)://host[:port]` browser CORS / Control WS origins (repeatable; comma-separated in env var). | **No** (alone, Control stays loopback-only) |

### Passing credentials & strict `Origin` checks

1. **Credentials**: Send `Authorization: Bearer <token>` (case-insensitive scheme, constant-time comparison) on HTTP and WebSocket Control requests. Where browser APIs cannot set custom headers, `?token=<url-encoded>` is accepted on `/api/v1/control` and `/` when `Authorization` is absent. Missing/invalid tokens return `401 Unauthorized` with `WWW-Authenticate: Bearer`.
2. **Loopback vs. LAN routes**: Control routes (`/`, `/api/v1/*`, `/api/v1/control`) reject non-loopback clients with `403 Forbidden` unless `--lan-control` is set. Device-facing routes (`/ws`, `/sdk/connekt-peer.js`, `/m`, `/demo/renderers.js`) stay open on LAN without Control tokens or `Origin` checks.
3. **Allowed `Origin` values**: Absent `Origin` (native/CLI/SDK clients), exact loopback origins (`http(s)://127.0.0.1(:port)?`, `localhost`, `[::1]`), `--allow-origin` entries, and (only when `--lan-control` is active) an `http`/`https` `Origin` whose canonical `(host, effective_port)` matches the single `Host` header.
4. **Rejected `Origin` values (`403 Forbidden`)**: `Origin: null` (including opening `examples/web-demo/index.html` via `file://`), non-`http(s)` schemes, duplicate `Origin` or `Host` headers, userinfo (`@`), paths/queries/fragments, port `0`, and spoofed hostnames (`localhost.evil.com`, `evil.localhost`). Allowed responses emit CORS headers with `Vary: Origin`, and allowed `OPTIONS` preflights succeed before auth.
5. **Bounded shutdown wait (`SIGINT` & Unix `SIGTERM`)**: `connekt-hub` installs signal handlers before advertising or printing `--ready-json`. On signal receipt, it stops accepting new work and waits up to a bounded `2s` cleanup limit to remove owned `adb reverse` tunnels and reap Bonjour (`dns-sd` / `avahi-publish-service`) child processes before exiting.
