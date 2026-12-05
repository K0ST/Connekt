# connekt PC Control API Specification (v1)

> 本文档定义了 `connekt-daemon` 对外暴露的本地 **HTTP + WebSocket Control API**。
> 任何语言编写的 PC 项目（Electron / Node.js / TypeScript / Python / Go / Swift / Flutter Desktop 等）均可将 `connekt-daemon` 作为 **Sidecar 子进程** 拉起，通过本接口快速集成多设备管理与双向通信能力。

---

## 1. 运行方式与默认地址

```bash
# 默认监听本机 9527（同时提供 Control API、局域网设备 /ws 接入与内置 Web 调试台）
connekt-daemon --listen 0.0.0.0:9527 --adb-reverse-port 19527
```

- **HTTP API Base URL**：`http://127.0.0.1:9527/api/v1`
- **实时双向事件流 WebSocket**：`ws://127.0.0.1:9527/api/v1/control`
- **内置 Web 调试台（Demo UI）**：`http://127.0.0.1:9527/`

> Payload 编码约定：由于底层协议 `payload` 为任意二进制字节，JSON API 中统一使用 **`payload_encoding`** 字段指明格式：
> - `"utf8"`（默认，适合 JSON / 文本 / 日志，直接写字符串）
> - `"base64"`（适合任意二进制数据，如图片、Protobuf、压缩包）

---

## 2. HTTP REST API

### 2.1 健康检查与状态

`GET /api/v1/health`

**响应 `200 OK`：**
```json
{
  "status": "ok",
  "version": "0.1.0",
  "uptime_ms": 48210,
  "transports": {
    "adb": { "enabled": true, "connected_devices": 2, "reverse_port": 19527 },
    "lan_ws": { "enabled": true, "listen": "0.0.0.0:9527" }
  },
  "online_peers": 3
}
```

### 2.2 获取在线节点（设备 / App）列表

`GET /api/v1/peers`

**响应 `200 OK`：**
```json
{
  "peers": [
    {
      "peer_id": "a1b2c3d4/com.demo.shop",
      "device_id": "dev-9f8e7d6c",
      "serial": "AAA",
      "package_name": "com.demo.shop",
      "app_name": "Demo Shop",
      "process_name": "com.demo.shop",
      "pid": 14820,
      "model": "Xiaomi 14",
      "manufacturer": "Xiaomi",
      "os_version": "14",
      "transports": ["adb", "lan"],
      "active_transport": "adb",
      "connected_at_ms": 1764759600000
    }
  ]
}
```

### 2.3 单向发送数据（数据型：`send`）

`POST /api/v1/send`

**请求体：**
```json
{
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "cmd",
  "payload_encoding": "utf8",
  "payload": "{\"action\":\"refresh\"}"
}
```
- `dst` 支持三种形式：
  - 单个 `peer_id`（单播）
  - `"*"`（广播给全部在线 App）
  - 字符串数组 `["peerA", "peerB"]`（一对多子集组播，Hub 自动去重并零拷贝扇出）

**响应 `200 OK`：**
```json
{
  "ok": true,
  "delivered_count": 1
}
```

### 2.4 请求-响应命令（命令型：`request`）

`POST /api/v1/request`

**请求体：**
```json
{
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "layout",
  "payload_encoding": "utf8",
  "payload": "{\"cmd\":\"dump_tree\"}",
  "timeout_ms": 5000
}
```

**成功响应 `200 OK`：**
```json
{
  "ok": true,
  "src": "a1b2c3d4/com.demo.shop",
  "ch": "layout",
  "payload_encoding": "utf8",
  "payload": "{\"root\":\"DecorView\",\"children\":[]}"
}
```

**业务错误 / 节点离线 / 超时响应 `200 OK`（或 `504`/`404` 携带标准错误体）：**
```json
{
  "ok": false,
  "err_code": "TIMEOUT",
  "err_msg": "Request timed out after 5000ms"
}
```

---

## 3. WebSocket 实时控制流 (`WS /api/v1/control`)

适合需要**实时接收高频推送**（如抓包、日志流、拓扑流量遥测、设备上下线事件）、**响应来自 Android 的 `REQ` 请求**，以及进行**零 Base64 开销的双向二进制流式传输**的外部 PC 客户端。控制消息使用 JSON 文本帧，流式数据分片使用 WebSocket **Binary 帧**。

### 3.1 Daemon → 外部 PC 客户端（事件推送）

#### 1) 初始同步 / 节点变更
```json
{
  "event": "peer_list",
  "peers": [ ... ]
}
```
```json
{
  "event": "peer_online",
  "peer": { ... }
}
```
```json
{
  "event": "peer_offline",
  "peer_id": "a1b2c3d4/com.demo.shop"
}
```

#### 2) 收到来自 Android 的单向消息 (`DATA`)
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

#### 3) 收到来自 Android 的请求 (`REQ`)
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

#### 4) 路由遥测事件（需 `subscribe` 时开启 `include_traffic: true`）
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
> `kind` 取值为 `"data"` / `"req"` / `"resp"` / `"stream"`；`dsts` 仅在子集组播时出现。

#### 5) 实时流生命周期事件（`stream_open` / Binary 分片 / `stream_close`）
- **收到对端开流**（客户端已通过 `register_stream` 注册该 `ch`）：
  ```json
  {
    "event": "stream_open",
    "stream_id": 7,
    "src": "a1b2c3d4/com.demo.shop",
    "ch": "files",
    "meta": { "name": "dump.hprof", "mime": "application/octet-stream" }
  }
  ```
- **收到流数据分片（WebSocket Binary Frame，零 Base64 / 零 JSON）**：
  ```text
  [ 4 字节大端序 stream_id (u32) ][ 原始分片字节 (raw payload) ]
  ```
- **流结束或被远端拒绝/取消**：
  ```json
  {
    "event": "stream_close",
    "stream_id": 7,
    "ok": false,
    "err_code": "STREAM_REJECTED",
    "err_msg": "video/mp4 rejected by policy"
  }
  ```

### 3.2 外部 PC 客户端 → Daemon（控制指令）

#### 1) 按频道/节点过滤订阅及开启流量遥测
```json
{
  "action": "subscribe",
  "channels": ["network", "log"],
  "peers": [],
  "include_traffic": true
}
```

#### 2) 发送单向消息 (`send`，支持单播 / 子集数组 / `"*"`)
```json
{
  "action": "send",
  "dst": ["d1/appA", "d2/appB"],
  "ch": "cmd",
  "payload_encoding": "utf8",
  "payload": "hello"
}
```

#### 3) 发起请求并等待结果 (`request`)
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
Daemon 收到响应后返回：
```json
{
  "event": "request_result",
  "call_id": "c-1001",
  "ok": true,
  "payload_encoding": "utf8",
  "payload": "{...}"
}
```

#### 4) 回复 Android 发起的请求 (`respond`)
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

#### 5) 二进制流式发送与接收 (`stream_open` / `register_stream` / Binary / `stream_close`)
- **注册入站流处理器**：`{"action":"register_stream","ch":"files"}`（反注册：`unregister_stream`）。
- **发起 0-RTT 出站流**（`dst` 支持单个 `peer_id`、数组或 `"*"`）：
  ```json
  {
    "action": "stream_open",
    "stream_id": 10,
    "dst": ["d1/appA", "d2/appB"],
    "ch": "files",
    "meta": { "mime": "image/png" }
  }
  ```
- **发送数据分片**：直接发送 WebSocket **Binary Frame**：`[4-byte BE stream_id][raw bytes]`（建议每片 ≤ 64 KiB）。
- **正常关闭 / 异常中止 / 拒绝入站流**：
  ```json
  { "action": "stream_close", "stream_id": 10, "ok": true }
  ```
  ```json
  { "action": "stream_close", "stream_id": 7, "ok": false, "err_code": "STREAM_REJECTED", "err_msg": "unsupported mime" }
  ```

---

## 4. 跨语言集成极简示例

### TypeScript / Electron
```ts
const ws = new WebSocket("ws://127.0.0.1:9527/api/v1/control");
ws.onmessage = (e) => {
  const msg = JSON.parse(e.data);
  if (msg.event === "message" && msg.ch === "network") {
    console.log("抓包数据:", msg.src, msg.payload);
  }
};
```

### Python
```python
import requests

peers = requests.get("http://127.0.0.1:9527/api/v1/peers").json()["peers"]
resp = requests.post("http://127.0.0.1:9527/api/v1/request", json={
    "dst": peers[0]["peer_id"],
    "ch": "layout",
    "payload": '{"cmd":"dump"}',
    "timeout_ms": 3000,
}).json()
```
