# connekt Wire Protocol Specification (v1)

> 本文档是 `connekt` 双端（Rust `connekt-core` 与 Kotlin `connekt-sdk`）通信协议的**唯一真相源（Single Source of Truth）**。任何语言实现的客户端或服务端，只要严格遵循本规范即可无缝互通。

---

## 1. 设计目标

1. **传输无关**：同一套帧格式直接运行于 ADB 反向隧道（原生 TCP 字节流）、局域网 WebSocket（Binary Message）及未来的公网 WSS 中继之上。
2. **业务无关**：Payload 永远是透明字节数组（`bytes`），通过 `channel` 字段分派业务模块，协议层不绑定具体业务序列化格式。
3. **三语义支持**：原生提供单向数据推送（`DATA`，支持单播 / 子集组播 / 全量广播）、带 `req_id` 配对及超时的请求-响应（`REQ`/`RESP`），以及零拷贝多路复用单向流（`STREAM_OPEN` / `STREAM_CHUNK` / `STREAM_CLOSE`）。
4. **多设备、多 App、多链路合并**：支持单台手机同时运行多个集成 SDK 的 App，以及同一个 App 同时存在 ADB 与 LAN 两条链路时自动去重合并与故障切换。

---

## 2. 二进制帧格式（Framing）

所有多字节整数字段均采用 **大端序（Big-Endian / Network Byte Order）**。

### 2.1 帧结构

```text
 0      2      3      4      5           9          13          15          19
+------+------+------+------+-----------+-----------+-----------+-----------+--------------------+---------------------+
|Magic | Ver  | Type |Flags |   ReqID   | StreamID  | HeaderLen |PayloadLen | Header (UTF-8 JSON)|  Payload (raw bytes)|
| (2B) | (1B) | (1B) | (1B) |   (4B)    |   (4B)    |   (2B)    |   (4B)    |   (HeaderLen B)    |   (PayloadLen B)    |
+------+------+------+------+-----------+-----------+-----------+-----------+--------------------+---------------------+
```

- **固定头部长度**：`19` 字节。
- **字段定义**：

| 偏移 | 长度 | 类型 | 字段名 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `0..2` | 2B | `[u8; 2]` | `magic` | 固定魔数 `0x43 0x4B`（ASCII `"CK"`）。不匹配则立即断开连接。 |
| `2` | 1B | `u8` | `version` | 协议版本，当前固定为 `0x01`。 |
| `3` | 1B | `u8` | `frame_type` | 帧类型枚举，见 [2.2 帧类型定义](#22-帧类型定义)。 |
| `4` | 1B | `u8` | `flags` | 位标志，默认 `0x00`：`0x01` 表示 `IS_ERROR`（适用于 `RESP` 与 `STREAM_CLOSE`）；其余位预留（加密/压缩）。 |
| `5..9` | 4B | `u32` | `req_id` | 请求关联 ID。`REQ` 发送方按连接单调递增（从 `1` 开始，跳过 `0`），`RESP` 原样回填；其他帧填 `0`。 |
| `9..13` | 4B | `u32` | `stream_id` | 流标识。非流式帧填 `0`；`STREAM_*` 帧为非零 `u32`，支持同连接帧级多路复用。 |
| `13..15` | 2B | `u16` | `header_len` | `Header` 区字节长度（`0..=65535`）。`0` 表示无 JSON Header。 |
| `15..19` | 4B | `u32` | `payload_len` | `Payload` 区字节长度。默认单帧上限 `16 MiB`（`16_777_216` 字节），超过则拒收并断连。 |
| `19..` | 变长 | UTF-8 | `header` | UTF-8 编码的 JSON Object（当 `header_len > 0` 时存在）。 |
| 紧随其后 | 变长 | `[u8]` | `payload` | 原始业务字节（当 `payload_len > 0` 时存在）。 |

> **WebSocket 承载规则**：在 WebSocket 链路（LAN / Relay）上，每个 WebSocket `Binary Message` 承载**完整的一帧**（即完整的 `19 + HeaderLen + PayloadLen` 字节），保持与 TCP 字节流完全一致的编解码逻辑。

### 2.2 帧类型定义 (`frame_type`)

| 值 | 名称 | 方向 | 说明 |
| :--- | :--- | :--- | :--- |
| `0x01` | `HELLO` | Client → PC | 建连后第一帧，客户端上报自身身份与设备信息 |
| `0x02` | `HELLO_ACK` | PC → Client | PC 确认握手成功，返回服务端信息与确认后的 `peer_id` |
| `0x03` | `PING` | 双向 | 心跳探测（`header_len = 0, payload_len = 0` 或携带时间戳） |
| `0x04` | `PONG` | 双向 | 心跳响应 |
| `0x05` | `PEER_LIST` | PC → Client | PC 同步当前在线节点列表（全量快照） |
| `0x10` | `DATA` | 双向 / 转发 | 单向数据推送（支持单播、`dsts` 子集组播、`"*"` 广播） |
| `0x11` | `REQ` | 双向 / 转发 | 请求帧（命令型：`request`），期待相同 `req_id` 的 `RESP` |
| `0x12` | `RESP` | 双向 / 转发 | 响应帧，必须与对应 `REQ` 保持相同 `req_id` |
| `0x20` | `STREAM_OPEN` | 双向 / 转发 | 0-RTT 打开单向流（携带 `stream_id`、`RouteHeader` 与可选 `meta`，支持单播 / 子集组播 / 广播） |
| `0x21` | `STREAM_CHUNK` | 双向 / 转发 | 流分片数据块（**`header_len = 0`，零 JSON 头开销**，仅凭 `stream_id` 零拷贝路由） |
| `0x22` | `STREAM_CLOSE` | 双向 / 转发 | 关闭流：正常 EOF（`flags = 0, header_len = 0`），或异常中止 / 接收端 `reject` / `cancel`（`flags = 0x01`） |

### 2.3 标准交叉测试向量（Golden Test Vector）

以下测试向量用于确保 Rust 与 Kotlin 两端编解码字节级 100% 一致：

- 输入：
  - `version = 1`, `frame_type = 0x10 (DATA)`, `flags = 0x00`, `req_id = 0`, `stream_id = 0`
  - `header = {"src":"pc","dst":"dev1/appA","ch":"ping"}`（42 字节 = `0x002A`）
  - `payload = b"hello"`（5 字节 = `0x00000005`）
- 期望编码结果（总计 `19 + 42 + 5 = 66` 字节，Hex 表示）：

```text
43 4b                                           # magic: "CK"
01                                              # version: 1
10                                              # type: DATA (0x10)
00                                              # flags: 0
00 00 00 00                                     # req_id: 0
00 00 00 00                                     # stream_id: 0
00 2a                                           # header_len: 42
00 00 00 05                                     # payload_len: 5
7b 22 73 72 63 22 3a 22 70 63 22 2c 22 64 73 74 # {"src":"pc","dst
22 3a 22 64 65 76 31 2f 61 70 70 41 22 2c 22 63 # ":"dev1/appA","c
68 22 3a 22 70 69 6e 67 22 7d                   # h":"ping"}
68 65 6c 6c 6f                                  # "hello"
```

---

## 3. 身份模型与路由规范

### 3.1 身份标识（Device 与 Peer）

为了同时满足 **单机多 App 共存** 与 **同一 App 多链路（ADB + LAN）合并**，采用两层标识：

- **`peer_id`（全局路由主键，由 Android SDK 决定并在所有链路上保持一致）**：
  - 格式：`<client_id>/<package_name>`（多进程场景可追加 `:<process_suffix>`）。
  - 其中 `client_id` 为 Android SDK 在本地持久化生成的 8–12 位随机短 ID（例如首次启动写入 SharedPreferences）。
  - **关键性质**：同一个 App 实例无论通过 ADB 还是 Wi-Fi 连上 PC，上报的 `peer_id` 完全一致，PC 端据此自动合并链路。
- **保留地址**：
  - `"pc"`：PC Hub 自身。
  - `"*"`：广播地址（发给除发送者之外的所有在线 Peer；仅支持 `DATA`，不支持 `REQ`）。
- **物理设备分组（`device_group_key`）**：
  - 通过 **ADB** 接入时，PC 侧可从专属临时端口精准获取 USB `serial` 并写入 `Peer` 元信息（且记忆 `peer_id -> serial` 映射，拔线切 Wi-Fi 后仍保留设备归属）。
  - 仅通过 **LAN** 接入时，使用客户端上报的 `device_id`（如 `ANDROID_ID` 或持久化 ID）进行设备分组。

### 3.2 各帧的 JSON Header 规范

#### 1) `HELLO` (`0x01`, Client → PC)
`payload_len = 0`，`header` 为：

```json
{
  "peer_id": "a1b2c3d4/com.demo.shop",
  "device_id": "dev-9f8e7d6c",
  "package_name": "com.demo.shop",
  "app_name": "Demo Shop",
  "process_name": "com.demo.shop",
  "pid": 14820,
  "platform": "android",
  "model": "Xiaomi 14",
  "manufacturer": "Xiaomi",
  "os_version": "14",
  "transport": "adb",
  "sdk_version": "0.1.0"
}
```

#### 2) `HELLO_ACK` (`0x02`, PC → Client)
`payload_len = 0`，`header` 为：

```json
{
  "hub_id": "pc",
  "hub_version": "0.1.0",
  "accepted_peer_id": "a1b2c3d4/com.demo.shop",
  "heartbeat_interval_ms": 10000
}
```

#### 3) `PEER_LIST` (`0x05`, PC → Client)
当任意 Peer 上线、下线或活跃链路发生变化时，PC 向所有在线 Peer 推送全量列表快照（`payload_len = 0`）：

```json
{
  "peers": [
    {
      "peer_id": "a1b2c3d4/com.demo.shop",
      "device_id": "dev-9f8e7d6c",
      "serial": "AAA",
      "package_name": "com.demo.shop",
      "app_name": "Demo Shop",
      "model": "Xiaomi 14",
      "os_version": "14",
      "transports": ["adb", "lan"],
      "active_transport": "adb"
    }
  ]
}
```

#### 4) `DATA` (`0x10`) 与 `REQ` (`0x11`)
`payload` 为业务原始字节，`header` 为：

```json
{
  "src": "pc",
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "network"
}
```

- **一对多子集组播（仅 `DATA` 与 `STREAM_OPEN`）**：当发送目标为多个指定 Peer 时，只需发送**单帧**并在 `RouteHeader` 中携带可选字段 `dsts`（为空时省略，单播与广播保持 0 字节额外开销）：
  ```json
  {
    "src": "dev1/com.appA",
    "dst": "",
    "dsts": ["pc", "dev2/com.appB"],
    "ch": "notice"
  }
  ```
- PC 收到来自客户端的 `DATA`/`REQ` 时，**强制校验/覆写 `src` 为该连接已鉴权的 `peer_id`**，防止伪造来源。
- 若 `dst == "pc"`：交由 PC 本地注册的 handler 及 Control API 订阅者处理。
- 若 `dst == "*"`（仅 `DATA` / `STREAM_OPEN`）：转发给除 `src` 外的所有在线 Peer，同时通知 PC 侧监听者。
- 若 `dsts` 非空：PC Hub 单次读取注册表去重、过滤 `src` 自身，并将编码后的 `Frame` 通过 `Bytes::clone()` **零拷贝扇出**到全部在线目标（可混合 `"pc"` 与任意多个 `peer_id`）。
- 若 `dst` 为另一个 `peer_id`：PC Hub 查找 `PeerRegistry`，直接通过目标 Peer 当前最高优先级活跃链路转发。
  - 若是 `REQ` 且目标 `dst` 不在线，PC Hub 立即构造 `RESP`（设置 `flags = 0x01 (IS_ERROR)`，`err_code = "PEER_OFFLINE"`）回传给 `src`。

#### 5) `RESP` (`0x12`)
`req_id` 必须与原 `REQ` 相同：
- **成功时**（`flags = 0x00`）：`payload` 为响应原始字节，`header` 为：
  ```json
  {
    "src": "a1b2c3d4/com.demo.shop",
    "dst": "pc",
    "ch": "layout"
  }
  ```
- **失败时**（`flags = 0x01 (IS_ERROR)`）：`payload_len = 0`，`header` 为：
  ```json
  {
    "src": "pc",
    "dst": "a1b2c3d4/com.demo.shop",
    "ch": "layout",
    "err_code": "PEER_OFFLINE",
    "err_msg": "Target peer is not connected"
  }
  ```

#### 6) 零拷贝多路复用流：`STREAM_OPEN` (`0x20`) / `STREAM_CHUNK` (`0x21`) / `STREAM_CLOSE` (`0x22`)
- **`STREAM_OPEN` (`0x20`)**：0-RTT 建流，携带非零 `stream_id`、`payload_len = 0`，`header` 为标准 `RouteHeader` 加可选 `meta`（`Map<String, String>`，为空时省略）：
  ```json
  {
    "src": "pc",
    "dst": "a1b2c3d4/com.demo.shop",
    "ch": "files",
    "meta": { "name": "dump.hprof", "mime": "application/octet-stream" }
  }
  ```
  - 支持与 `DATA` 相同的 `dst` / `dsts` / `"*"` 路由。
  - **并发 ID 零冲突**：PC Hub 内部以 `(src_peer_id, upstream_stream_id)` 为主键，为每条下游接收链路分配独立的 `downstream_stream_id`，彻底避免多端同时使用相同 `stream_id` 冲突。
- **`STREAM_CHUNK` (`0x21`)**：热路径分片帧，**`header_len = 0`（无 JSON 头）**，仅凭 19 字节固定头中的 `stream_id` 路由；SDK 默认按 **64 KiB** 自动切片以防止大流造成队头阻塞，PC Hub 通过 `Bytes::clone()` 零拷贝转发。
- **`STREAM_CLOSE` (`0x22`)**：
  - **正常结束（EOF）**：发送端发送 `flags = 0x00, header_len = 0, payload_len = 0`。
  - **异常中止 / 接收端提前拒收或取消**：设置 `flags = 0x01 (IS_ERROR)`，并在 JSON `header` 中携带 `err_code`（`STREAM_REJECTED` / `STREAM_CANCELLED` / `NO_HANDLER` / `HANDLER_ERROR` / `PEER_OFFLINE`）与 `err_msg`。
  - **组播单点拒收语义**：一对多组播流中，单个接收端发送 `STREAM_CLOSE(STREAM_REJECTED)` 或断连时，Hub 仅将该接收端从下游列表移除，其余接收端不受影响；当且仅当最后一个接收端退出时，Hub 才向上游发送 `STREAM_CLOSE` 通知停发。
  - **有界缓冲与防泄漏**：单流默认有界缓冲 `32` 块、单 Hub 默认最大并发活跃流 `64` 条；任意一端物理断线时，Hub 立即向所有关联对端下发 `STREAM_CLOSE(PEER_OFFLINE)` 并清空路由表。

### 3.3 标准错误码 (`err_code`)

| 错误码 | 含义 |
| :--- | :--- |
| `PEER_OFFLINE` | 目标 `dst` 节点不在线或传输中途断开 |
| `TIMEOUT` | 等待 `RESP` 超时（由调用方本地生成） |
| `NO_HANDLER` | 对端未注册对应 `channel` 的请求处理器或流处理器 |
| `HANDLER_ERROR` | 对端业务处理器执行抛出异常或发送端主动 `abort()` |
| `INVALID_REQUEST` | 请求参数非法（例如对 `REQ` 使用 `"*"`、空目标列表或超过活跃流上限） |
| `INTERNAL_ERROR` | 内部路由或传输异常 |
| `STREAM_REJECTED` | 接收端检查 `meta` 后主动调用 `stream.reject(reason)` 拒收该流 |
| `STREAM_CANCELLED` | 接收端中途调用 `stream.cancel()` 或提前退出/丢弃未消费完的流 |

---

## 4. 连接生命周期、心跳与多链路切换

1. **握手超时**：底层 TCP / WebSocket 建连后，客户端必须在 `5s` 内发送 `HELLO`；PC 收到并校验后立即回复 `HELLO_ACK`，并随后推送一次 `PEER_LIST`。超时未握手则断开连接。
2. **心跳保活**：
   - 客户端每 `10s`（以 `HELLO_ACK` 下发值为准）发送 `PING`，PC 收到后立即回复 `PONG`。
   - 任意一端超过 `30s` 未收到来自对端的任何帧，判定连接死亡并主动关闭。
3. **重连策略（Android SDK）**：
   - 断线后按指数退避自动重连：`500ms → 1s → 2s → 4s → 5s (上限)`，连接成功后重置退避计时。
4. **多链路合并与优先级**：
   - 链路优先级固定为：**`adb` (100) > `lan` (50) > `relay` (10)**。
   - 同一 `peer_id` 下允许同时维持多条不同 `transport` 类型的活跃连接；PC 与 SDK 发送数据时自动选择当前优先级最高的活跃连接。
   - 若同 `peer_id` 同 `transport` 出现新连接（例如 App 重启或网络闪断重连），新连接握手成功后平滑替换旧连接并关闭旧 Socket。

---

## 5. 传输层细节规范

### 5.1 ADB Transport（默认链路）

- **ADB Server 地址**：`127.0.0.1:${ANDROID_ADB_SERVER_PORT:-5037}`。若首次连接返回 `ConnectionRefused`，PC 尝试调用一次 `adb start-server` 后重试。
- **设备监听**：PC 与 `5037` 建立长连接，发送 `host:track-devices-l`（若不支持则降级为 `host:track-devices`），持续解析设备列表。
- **单机多 App 反向隧道**：
  - 每当发现状态为 `device` 的新设备 `<serial>`：
    1. PC 在本机绑定随机空闲回环端口：`127.0.0.1:0` → 获得系统分配端口 `<local_port>`。
    2. PC 向 `5037` 发送 `host:transport:<serial>`，再发送 `reverse:forward:tcp:19527;tcp:<local_port>`（默认手机端回环端口 `19527`，可配置）。
    3. 所有接入 `<local_port>` 的 TCP 连接自动标记 `transport = "adb"` 与 `serial = "<serial>"`。
  - 当设备从 `track-devices-l` 中消失或状态变为 `offline`：PC 立即关闭 `<local_port>` 监听，并终止归属于该 `<serial>` 的 ADB 连接会话。
  - 当 PC Hub 优雅退出时，向每台在线设备发送 `reverse:killforward:tcp:19527` 清理映射。
- **Android SDK 侧**：`AdbTransportClient` 作为普通 TCP 客户端直接连接 `127.0.0.1:19527`（仅需常规 `INTERNET` 权限，100% 兼容非 Root Android 5–15）。

### 5.2 LAN WebSocket Transport（局域网链路）

- **PC 服务端**：监听 `0.0.0.0:9527`（可配置），WebSocket 路径为 `/ws`。
- **局域网自动发现（UDP 广播）**：
  - PC 每 `2s` 向局域网广播地址 `255.255.255.255:19528`（及各活动网段广播地址）发送 UTF-8 JSON 探测包：
    ```json
    {
      "magic": "connekt",
      "version": 1,
      "ws_port": 9527,
      "hub_name": "MacBook-Pro"
    }
    ```
  - Android SDK 监听 UDP `19528` 收到广播后，结合数据报源 IP 构造 `ws://<source_ip>:<ws_port>/ws` 自动建连；若所处 Wi-Fi 禁止广播，也支持开发者手动配置或输入 `ws://<pc_ip>:9527/ws`。
