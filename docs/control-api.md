# adbcom PC Control API Specification (v1)

> 本文档定义了 `adbcom-daemon` 对外暴露的本地 **HTTP + WebSocket Control API**。
> 任何语言编写的 PC 项目（Electron / Node.js / TypeScript / Python / Go / Swift / Flutter Desktop 等）均可将 `adbcom-daemon` 作为 **Sidecar 子进程** 拉起，通过本接口快速集成多设备管理与双向通信能力。

---

## 1. 运行方式与默认地址

```bash
# 默认监听本机 9527（同时提供 Control API、局域网设备 /ws 接入与内置 Web 调试台）
adbcom-daemon --listen 0.0.0.0:9527 --adb-reverse-port 19527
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
- `dst` 可为具体 `peer_id`，或 `"*"`（广播给全部在线 App）。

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

适合需要**实时接收高频推送**（如抓包、日志流、设备上下线事件）以及**响应来自 Android 的 `REQ` 请求**的外部 PC 客户端。所有消息为 JSON 文本帧。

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

### 3.2 外部 PC 客户端 → Daemon（控制指令）

#### 1) 按频道过滤订阅（可选，默认订阅全部）
```json
{
  "action": "subscribe",
  "channels": ["network", "log"]
}
```

#### 2) 发送单向消息 (`send`)
```json
{
  "action": "send",
  "dst": "a1b2c3d4/com.demo.shop",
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
