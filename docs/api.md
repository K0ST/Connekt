# Connekt Cross-Platform Unified API Contract (v2)

> 本文档定义 Connekt 全平台（**Android Kotlin**、**iOS Swift**、**H5/JS/TS**、**PC Rust / Python**）的统一对外接口契约，与 `docs/protocol.md`（二进制线协议）及 `docs/control-api.md`（Daemon 控制面协议）共同构成项目接口真相源。

---

## 1. 仓库目录结构与制品坐标

```text
connekt/
├── Package.swift                  # SwiftPM 根目录入口（https://github.com/K0ST/Connekt.git）
├── server/
│   ├── connekt-core/              # Rust Hub 核心库（crates.io: connekt-core）
│   └── connekt-hub/               # PC Hub / Sidecar 二进制（GitHub Releases）
├── clients/
│   ├── android/                   # Maven Central: dev.mobra.connekt:connekt-sdk & connekt-sdk-no-op
│   │   ├── connekt-sdk/           # Android Peer SDK（Kotlin: dev.mobra.connekt）
│   │   └── connekt-sdk-no-op/     # Android Release 空实现桩（100% 签名镜像）
│   ├── ios/                       # SwiftPM: Connekt & ConnektNoOp
│   │   ├── Package.swift          # 本地开发 Swift Package
│   │   ├── Sources/Connekt/       # iOS Peer SDK（Swift，零第三方依赖 + PrivacyInfo）
│   │   ├── Sources/ConnektNoOp/   # iOS Release 空实现桩（100% 签名镜像）
│   │   └── Tests/                 # ConnektTests + ConnektNoOpTests 契约测试
│   ├── js/                        # npm: @connekt/client
│   │   └── src/
│   │       ├── common.ts          # Control 与 Peer 共享值类型（Target / Payload / Error / PeerInfo）
│   │       ├── index.ts           # Control SDK（@connekt/client）
│   │       ├── peer.ts            # H5 / Browser Peer SDK（@connekt/client/peer）
│   │       └── sidecar.ts         # Node Sidecar 托管（@connekt/client/sidecar）
│   └── python/                    # PyPI: connekt（Python Control SDK + Sidecar）
├── examples/                      # 独立演示工程（android-demo / ios-demo / web-demo）
├── docs/
│   ├── api.md                     # 本文档：跨平台统一 API 契约
│   ├── protocol.md                # CK v1 二进制帧协议
│   ├── control-api.md             # Hub HTTP + Control WS 协议
│   ├── releasing.md               # 发版与校验指南
│   └── design-system.md           # 视觉与品牌规范
└── tools/
    ├── check/check-all.sh         # 全端自动化校验（ASCII / Rust / TS / Python / Android / iOS Swift）
    ├── release/release-local.sh   # 本地打包与隔离消费者校验
    └── brand/                     # 品牌图标与资源生成脚本
```

---

## 2. 两类角色与参数顺序规范

1. **Peer SDK（Android / iOS / H5 Peer `@connekt/client/peer`）**
   - 默认目标为 PC Hub（`Target.PC = "pc"`）。
   - 发送与 RPC 参数顺序统一为：**数据在前，可选目标 `to` 在后**（`post(data, to)`、`send(data, to)`、`request(data, to, timeoutMs)`）；流接口为 `openStream(to, meta)`。
   - 同时提供零样板单例 `Connekt` 与多实例客户端（`ConnektClient` / `ConnektPeer`）。
   - **先注册监听、后启动安全**：iOS 与 H5 的 `Connekt` 单例惰性初始化内部路由表，在 `start()` / `connect()` 之前调用 `Connekt.channel("x").onMessage(...)` 不会丢回调。
   - **默认无线策略**：Android 与 iOS 默认开启 USB 通道、默认关闭局域网无线（`enableLan = false`），避免 iOS 在纯 USB 调试时触发不必要的“本地网络”权限弹窗；开启 LAN 时默认 `HOT_STANDBY` 热备无缝切换。
2. **Control SDK（PC Rust `connekt-core` / TS `@connekt/client` / Python `connekt`）**
   - 处于 Hub 侧，无默认 `PC` 目标，必填目标 `to` 在前、数据在后（`send(to, data)`、`request(to, data, timeoutMs)`、`openStream(to, meta)`）。

---

## 3. 全平台公共值类型（100% 语义对齐）

- **`Target`**：`PC = "pc"`、`ALL = "*"`（Swift 为 `Target.pc` / `Target.all`）。
- **`TransportKind`**：`adb (100)`、`usbmux (100)`、`lan (50)`、`custom (25)`、`relay (10)`。
- **`ErrorCode`**：`PEER_OFFLINE`、`TIMEOUT`、`NO_HANDLER`、`HANDLER_ERROR`、`INVALID_REQUEST`、`INTERNAL_ERROR`、`STREAM_REJECTED`、`STREAM_CANCELLED`。
- **`Payload`**：不可变字节载体，统一提供 `.bytes`、`.text`、`.size`、`.isEmpty`、JSON 便捷方法、`Payload.of(...)` 与 `Payload.EMPTY`。
- **`PeerInfo`**：`platform` 取值 `"android" | "ios" | "web"`，`active_transport` 支持 `"adb" | "usbmux" | "lan" | "relay"`。
- **`Subscription`**：幂等 `cancel()`。

---

## 4. 全平台调用对照总表

| 场景 | Android (Kotlin) | iOS (Swift) | H5 Peer (`@connekt/client/peer`) | PC Control (`@connekt/client`) | Python (`connekt`) | Rust (`connekt-core`) |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **启动 / 连接** | `Connekt.init(ctx)` | `Connekt.start()` | `await Connekt.connect()` | `await ConnektClient.connect()` | `with ConnektClient() as c:` | `ConnektHub::builder().start().await` |
| **频道句柄** | `Connekt.channel("x")` | `Connekt.channel("x")` | `Connekt.channel("x")` | `c.channel("x")` | `c.channel("x")` | `hub.channel("x")` |
| **非阻塞发** | `ch.post("hi")` | `ch.post("hi")` | `ch.post("hi")` | *(用 `send`)* | *(用 `send`)* | *(用 `send`)* |
| **可靠发送** | `ch.send("hi", to)` | `try await ch.send("hi", to:)` | `await ch.send("hi", to)` | `await ch.send(to, "hi")` | `ch.send(to, "hi")` | `ch.send(to, b"hi").await` |
| **双向 RPC** | `ch.request("q", to)` | `try await ch.request("q", to:)` | `await ch.request("q", to)` | `await ch.request(to, "q")` | `ch.request(to, "q")` | `ch.request(to, b"q", t).await` |
| **接收消息** | `ch.onMessage { }` | `ch.onMessage { }` | `ch.onMessage(() => {})` | `ch.onMessage(() => {})` | `ch.on_message(fn)` | `ch.on_message(fn).await` |
| **响应 RPC** | `ch.onRequest { }` | `ch.onRequest { }` | `ch.onRequest(() => ...)` | `ch.onRequest(() => ...)` | `ch.on_request(fn)` | `ch.on_request(fn).await` |
| **发送流** | `ch.openStream(to, m)` | `try await ch.openStream(to:, meta:)` | `ch.openStream(to, m)` | `ch.openStream(to, m)` | `ch.open_stream(to, m)` | `ch.open_stream(to, m).await` |
| **接收流** | `ch.onStream { }` | `ch.onStream { }` | `ch.onStream(async s => {})` | `ch.onStream(async s => {})` | `ch.on_stream(fn)` | `ch.on_stream(fn).await` |
| **停止 / 关闭** | `Connekt.stop()` | `Connekt.stop()` | `Connekt.disconnect()` | `c.close()` | `c.close()` | `hub.shutdown()` |
