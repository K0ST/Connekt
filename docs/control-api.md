# PC Control API Specification (v1)

> This document specifies the local **HTTP REST + WebSocket Control API** exposed by `connekt-hub`. Any desktop application or tool (Electron, Node.js, TypeScript, Python, Go, Swift, Flutter Desktop, CLI harnesses) can spawn `connekt-hub` as a managed **Sidecar** and control every connected device through this interface.

---

## 1. Running `connekt-hub` & Default Endpoints

```bash
# Default: listens on 0.0.0.0:9527 for LAN device /ws, while restricting Control routes to loopback only
connekt-hub --listen 0.0.0.0:9527 --adb-reverse-port 19527

# Explicit LAN Control API access (auto-generates a 256-bit Bearer token if --auth-token is omitted)
connekt-hub --listen 0.0.0.0:9527 --lan-control

# Explicit Bearer token enforced on ALL Control requests (including loopback) + custom web dashboard Origin
connekt-hub --listen 0.0.0.0:9527 --lan-control --auth-token "$CONNEKT_AUTH_TOKEN" \
  --allow-origin https://dashboard.example.local

# Sidecar mode: loopback-only ephemeral port + single JSON ready line on stdout (zero extra tokens needed)
connekt-hub-headless --listen 127.0.0.1:0 --no-lan-ws --ready-json
```

- **HTTP REST Base URL**: `http://127.0.0.1:9527/api/v1`
- **Real-time Control WebSocket**: `ws://127.0.0.1:9527/api/v1/control`
- **Embedded Web Debugger (full build)**: `http://127.0.0.1:9527/`
- **Zero-install Mobile H5 Companion (full build)**: `http://127.0.0.1:9527/m`
- **Browser Peer SDK Module (full & headless)**: `http://127.0.0.1:9527/sdk/connekt-peer.js`

A Hub bound to `127.0.0.1` or `[::1]` accepts local connections only. It returns an empty `lan_urls` list and skips UDP and Bonjour announcements. When you specify a LAN address, the Hub advertises only that address.

### Separate products

This feature requires a Hub and clients with app ID support. The `v0.1.0` tag predates this feature. For local development, build both sides from the same checkout.

The default Hub accepts clients with no app ID. To run a separate Hub for one product, start it with `connekt-hub --app-id demo --ready-json`. Use the returned `http_url` for the PC client and the same ID on every client. Without `--listen`, a named Hub uses an available port. It also picks matching USB ports automatically.

| Client | Setting |
| --- | --- |
| Android | `Connekt.init(context) { appId = "demo" }` |
| iOS | `Connekt.start { $0.appId = "demo" }` |
| Browser | `Connekt.connect({ appId: "demo", url })` |
| Node.js | `ConnektClient.connect({ appId: "demo", baseUrl })` |
| Python | `ConnektClient(base_url, app_id="demo")` |
| Embedded Rust Hub | `ConnektHub::builder().with_app_id("demo")` |

For direct HTTP or Control WebSocket requests, include `?app_id=demo`. The health endpoint also works without this parameter. The browser demo reads it from `/m?app_id=demo`. A `peer_id` identifies one recipient within the group.

### 1.1 Access Control, Authentication & CORS (`Origin`) Policy

1. **Loopback-only Control API by default**:
   - **Control routes** (`/`, `/api/v1/health`, `/api/v1/peers`, `/api/v1/send`, `/api/v1/request`, `/api/v1/control`) accept **loopback clients only** (`127.0.0.1`, `::1`, `::ffff:127.0.0.1`) unless `--lan-control` is enabled. Non-loopback clients receive `403 Forbidden` (`{"ok":false,"err_code":"FORBIDDEN","err_msg":"..."}` on `/api/*`, plain text on `/`).
   - **Device-facing routes** (`/ws`, `/sdk/connekt-peer.js`, `/m`, `/demo/renderers.js`) stay open on LAN so phones and H5 peers connect seamlessly without a Control token or `Origin` restriction.
   - **Sidecar mode** (`--listen 127.0.0.1:0 --no-lan-ws`) requires zero auth configuration.
2. **CLI flags & environment variables**:
   - `--lan-control` (`CONNEKT_LAN_CONTROL`, default `false`): Enables non-loopback Control access with mandatory Bearer token authentication. When `--auth-token` is omitted, the Hub generates a 64-character hex (256-bit OS CSPRNG) token, logs it on startup, includes `"auth_token"` in `--ready-json`, and requires it for non-loopback Control clients while keeping loopback zero-friction.
   - `--auth-token <token>` (`CONNEKT_AUTH_TOKEN`, non-empty, no whitespace): Enforces explicit Bearer authentication on **all** Control requests (including loopback), with or without `--lan-control`, and includes `"auth_token"` in `--ready-json`. `/api/v1/health` never exposes `auth_token`.
   - `--allow-origin <origin>` (repeatable; `CONNEKT_ALLOW_ORIGIN`, comma-separated): Additional allowed `http(s)://host[:port]` origins validated at startup.
   - `--ready-json` includes `"lan_control": bool` and (when auth is active) `"auth_token": string`.
3. **Passing credentials**:
   - Send `Authorization: Bearer <token>` (case-insensitive scheme, constant-time comparison) on all Control HTTP and WebSocket requests.
   - Where custom WebSocket/navigation headers are unavailable in browsers, `?token=<url-encoded>` is also accepted on `/api/v1/control` and `/` (the embedded Web Debugger reads `?token=` from the URL and forwards it automatically on REST and Control WS) when `Authorization` is absent.
   - Missing or invalid credentials return `401 Unauthorized` with `WWW-Authenticate: Bearer` (`{"ok":false,"err_code":"UNAUTHORIZED","err_msg":"..."}` on `/api/*`, plain text on `/`).
4. **Strict HTTP CORS & Control WebSocket `Origin` enforcement**:
   - Applied to all Control routes (`/`, `/api/v1/*`, `/api/v1/control`):
   - **Allowed (default, `--lan-control` off)**: absent `Origin` header (native/Node/Python/curl/Sidecar clients), exact loopback origins (`http(s)://127.0.0.1(:port)?`, `http(s)://localhost(:port)?`, `http(s)://[::1](:port)?`), and `--allow-origin` entries.
   - **Same-`Host` LAN origin (when `--lan-control` is enabled)**: in addition to loopback and `--allow-origin`, an `http`/`https` `Origin` whose canonical `(host, effective_port)` exactly matches the request's single `Host` header is allowed on both HTTP Control routes and WS `/api/v1/control`. This allows the built-in Web Debugger at `http://<lan-ip>:<port>/?token=<token>` to connect out of the box while keeping Bearer / `?token=` authentication mandatory on non-loopback (`401 Unauthorized`). Third-party cross-origin LAN web dashboards still require `--allow-origin`.
   - **Rejected (`403 Forbidden`)** — blocking cross-site GET, simple POST CSRF, `OPTIONS` preflight, and `/api/v1/control` WS pre-upgrade: `Origin: null` (including opening `examples/web-demo/index.html` directly via `file://` — always open `http://127.0.0.1:9527/` served by `connekt-hub`), non-`http(s)` schemes, multiple `Origin` or `Host` headers, userinfo (`@`), paths/queries/fragments, backslashes, port `0`/empty port, mismatched host/port, and spoofed hostnames (`localhost.evil.com`, `127.0.0.1.evil.com`, `evil.localhost`).
   - Allowed browser responses emit `Access-Control-Allow-Origin: <origin>`, `Access-Control-Allow-Methods: GET, POST, OPTIONS`, `Access-Control-Allow-Headers: Authorization, Content-Type`, and `Vary: Origin`. Allowed `OPTIONS` preflights succeed before auth.
5. **Graceful shutdown (`SIGINT` & Unix `SIGTERM`)**:
   - `connekt-hub` installs `SIGINT` and Unix `SIGTERM` handlers before spawning advertisers or printing `--ready-json`. On signal receipt, it stops accepting new requests, tears down `adb reverse` tunnels, and reaps Bonjour (`dns-sd` / `avahi-publish-service`) child processes within a `2s` drain timeout before exiting cleanly with status `0`.

> **Payload encoding & limits**: Because wire payloads are arbitrary bytes, JSON endpoints accept `payload_encoding`:
> - `"utf8"` (default) — UTF-8 text or JSON strings.
> - `"base64"` — Arbitrary binary data. The Hub also uses this encoding for text that would exceed the 32 MiB JSON message limit after escaping.
>
> Decoded payload bytes are capped at `16 MiB` (`16_777_216` bytes) per frame across both HTTP REST and Control WebSocket endpoints (matching the wire protocol limit).

---

## 2. HTTP REST API

### 2.1 Health & Transport Status

`GET /api/v1/health`

```json
{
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
  "online_peers": 3
}
```

### 2.2 List Online Peers

`GET /api/v1/peers`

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

### 2.3 Send Unidirectional Message (`send`)

`POST /api/v1/send`

```json
{
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "cmd",
  "payload_encoding": "utf8",
  "payload": "{\"action\":\"refresh\"}"
}
```

`dst` accepts:
- A single `peer_id` (unicast)
- `"*"` (broadcast to all online peers)
- A string array `["peerA", "peerB"]` (zero-copy subset multicast)

**Response (`200 OK`)**:
```json
{
  "ok": true,
  "delivered_count": 1
}
```

The count measures queue acceptance. A single device that stays busy past the queue timeout returns HTTP `504` with `TIMEOUT`. A device missing from the Hub returns HTTP `404` with `PEER_OFFLINE`. With several destinations, check the count for partial delivery.

### 2.4 Request / Response (`request`)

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

**Error (`PEER_OFFLINE`, `TIMEOUT`, `NO_HANDLER`, etc.)**:
```json
{
  "ok": false,
  "err_code": "TIMEOUT",
  "err_msg": "Request timed out after 5000ms"
}
```

---

## 3. Real-Time Control WebSocket (`WS /api/v1/control`)

Use `/api/v1/control` for high-frequency inbound telemetry, peer online/offline events, responding to peer-initiated `REQ` calls, and **zero-Base64 binary streaming** (control commands use JSON text frames; stream chunks use raw WebSocket **Binary frames**).

### 3.1 Hub → Control Client (Events)

#### 1) Peer Topology Events

Replace the local peer list on every `peer_list`. The Hub sends a snapshot at connection time and again if the client misses updates.

```json
{ "event": "peer_list", "peers": [ ... ] }
{ "event": "peer_online", "peer": { ... } }
{ "event": "peer_updated", "peer": { ... } }
{ "event": "peer_offline", "peer_id": "a1b2c3d4/com.demo.shop" }
```

#### 2) Inbound Message (`DATA`)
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

#### 3) Inbound Request (`REQ`)

The Hub assigns a new `req_id` to each forwarded request. Echo that number in `respond` on the same control connection with the original source as `dst` and the same `ch`. The Hub maps the first valid reply back to the original device session and ignores late or duplicate replies.

Requests go directly to matching control clients. If no client matches, the sender receives `NO_HANDLER`. If all matching queues are full, it receives `INTERNAL_ERROR` immediately.

```json
{
  "event": "request",
  "req_id": 42,
  "src": "a1b2c3d4/com.demo.shop",
  "ch": "mock",
  "payload_encoding": "utf8",
  "payload": "{\"path\":\"/api/config\"}"
}
```

#### 4) Routing Traffic Telemetry (opt-in via `include_traffic: true`)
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
`kind` is `"data"`, `"req"`, `"resp"`, or `"stream"`. For peer broadcasts and multicast messages, `dsts` lists recipients the Hub accepted for delivery. A missing or full destination makes `ok` false. Queueing a message does not confirm that the remote app has processed it.

#### 5) Binary Stream Lifecycle (`stream_open` / Binary Chunks / `stream_close`)
- Choose a different odd ID for each upload. For downloads, reuse the exact ID the Hub sends. The current Hub reserves even IDs from `0x40000000` through `0x7ffffffe` for downloads.
- **Inbound stream open** (after calling `register_stream` for `ch`):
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

### 3.2 Control Client → Hub (Actions)

#### 1) Subscribe & Filter
```json
{
  "action": "subscribe",
  "channels": ["network", "log"],
  "peers": [],
  "include_traffic": true
}
```

#### 2) Send Message (`send` — unicast, array, or `"*"`)
```json
{
  "action": "send",
  "dst": ["d1/appA", "d2/appB"],
  "ch": "cmd",
  "payload_encoding": "utf8",
  "payload": "hello"
}
```

#### 3) Initiate Request (`request`)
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
The Hub replies with:
```json
{
  "event": "request_result",
  "call_id": "c-1001",
  "ok": true,
  "payload_encoding": "utf8",
  "payload": "{...}"
}
```

#### 4) Respond to Peer Request (`respond`)
```json
{
  "action": "respond",
  "req_id": 42,
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "mock",
  "ok": true,
  "payload_encoding": "utf8",
  "payload": "{\"mocked\":true}"
}
```

#### 5) Binary Streams (`register_stream` / `stream_open` / Binary / `stream_close`)
- Register inbound stream channel: `{"action":"register_stream","ch":"files"}` (`unregister_stream` to remove).
- Start an upload with a nonzero odd `stream_id` and set `strict_stream_ids` to `true`. The Hub rejects zero or even IDs in this mode. Older clients that omit the flag may use small sequential IDs as described in the [wire protocol](./protocol.md#stream-ids-and-direction). Use a peer ID, a list of IDs or `"*"` for `dst`.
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
- Write chunks via WebSocket **Binary Frame**: `[4-byte BE stream_id][raw bytes]` (recommended ≤ 64 KiB per frame).
- Use `ok: true` to finish your upload. Use `ok: false` with the original stream ID to abort an upload or reject a download.
  ```json
  { "action": "stream_close", "stream_id": 1, "ok": true }
  { "action": "stream_close", "stream_id": 1073741826, "ok": false, "err_code": "STREAM_REJECTED", "err_msg": "unsupported mime" }
  ```

Each open upload writes chunks in order. The Hub can read ahead up to 16 chunks per stream with a shared 4 MiB allowance per Control connection. One larger frame can occupy the entire allowance. Once a limit is reached, the Hub waits for space before reading more commands. If requests need predictable latency during sustained uploads, use a separate Control connection for them.

---

## 4. Official SDK Options & Minimal Raw Examples

::: tip Prefer the Official SDKs
For production integrations, use [`@connekt/client`](/sdks/typescript) or [`connekt` (Python)](/sdks/python) instead of writing raw HTTP/WS code by hand.
- **Auth token**: Both TypeScript (`new ConnektClient({ baseUrl, token })` / `spawnDaemon({ token })`) and Python (`ConnektClient(base_url, token=...)` / `spawn_daemon(..., token=...)`) propagate `Authorization: Bearer <token>` and `?token=` automatically.
- **Connect timeout**: TypeScript `client.connect(timeoutMs?)` and Python `client.connect(timeout=5.0)` accept per-call connect timeouts.
- **Browser peer diagnostics**: `@connekt/client/peer` exposes `onProtocolError?: (err: ConnektError) => void` on `ConnektPeerOptions` for malformed wire-frame telemetry.
:::

### Raw Browser / Node WebSocket
```ts
const ws = new WebSocket("ws://127.0.0.1:9527/api/v1/control");
ws.onmessage = (e) => {
  const msg = JSON.parse(e.data);
  if (msg.event === "message" && msg.ch === "network") {
    console.log("Packet:", msg.src, msg.payload);
  }
};
```

### Raw Python HTTP
```python
import json, urllib.request

with urllib.request.urlopen("http://127.0.0.1:9527/api/v1/peers") as r:
    peers = json.loads(r.read())["peers"]
print("Online peers:", [p["peer_id"] for p in peers])
```
