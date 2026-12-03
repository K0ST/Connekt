# adbcom

**adbcom** 是一个面向 PC ↔ 多台 Android 设备（以及单台设备内多个 App）的**业务无关双向通信基础库与守护进程**。

默认通过 **ADB 反向隧道**（直连本机 ADB Server `127.0.0.1:5037`，零 Root、不阻塞正常 `adb logcat`）传输数据，并将底层链路完整抽象，支持扩展 **局域网 WebSocket** 与 **公网中继 WSS**，同一 App 多链路自动合并并按优先级切换。

![adbcom 连接架构示意图](docs/assets/architecture.svg)

## 核心特性

- **自动发现与多机多 App 管理**：实时感知 USB / 局域网设备上线，支持同一台非 Root Android 设备上多个不同 App 同时独立接入。
- **双语义业务无关通信**：
  - **数据型（`send`）**：单向推送，适用于实时日志、HTTP 抓包流、性能上报。
  - **命令型（`request`）**：带 `req_id` 关联与超时控制的请求-响应，适用于下发调试命令、拉取 UI 布局树。
  - **按 `channel` 模块化分发**：Payload 永远为透明原始字节，不绑定具体业务序列化格式。
- **星型路由与任意互传**：PC 作为中心 Hub，支持 `PC ↔ 任意 App`、`同手机 App A ↔ App B`、`跨手机 / 跨链路互传` 以及全局广播。
- **可插拔传输层抽象**：
  - `AdbTransport`（默认，最高优先级）：直连 `127.0.0.1:5037` + 每设备独立临时端口 `reverse:forward:tcp`。
  - `LanWsTransport`（局域网，次优先级）：UDP 广播发现 / 手动 IP + WebSocket 长连接。
  - `RelayWsTransport`（架构预留）：复用 WebSocket 协议无缝延伸至公网中继。
  - 同一 App 同时在线时自动合并链路，拔线无感切换。
- **开源友好、跨语言易集成**：
  - **PC 侧（Rust）**：既提供纯净的核心库 `adbcom-core`（供 Rust/Tauri 嵌入），也提供单文件 Sidecar 守护进程 `adbcom-daemon`（对外暴露标准 HTTP + WebSocket Control API，供 Electron/Node、Python、Go、Swift 等任意语言项目快速集成）。
  - **Android 侧（Kotlin）**：轻量级 `adbcom-sdk`（无 NDK 依赖），配套 `adbcom-sdk-no-op` 实现 Release 零侵入剥离。

## 仓库目录结构

```text
adbcom/
├── docs/
│   ├── protocol.md          # 字节级双端通信协议规范（唯一真相源）
│   ├── control-api.md       # PC 守护进程本地 HTTP + WebSocket Control API 规范
│   └── assets/
│       └── architecture.svg # 连接与路由架构示意图
├── pc/                      # Rust Workspace (Phase 1 & Phase 3)
│   ├── adbcom-core/         # 核心库：Transport 抽象、协议编解码、PeerRegistry、HubRouter
│   └── adbcom-daemon/       # Sidecar 守护进程 + Control API + 内置极简 Web 调试台
└── android/                 # Kotlin Gradle 工程 (Phase 2 & Phase 4)
    ├── adbcom-sdk/          # Android 正式 SDK
    ├── adbcom-sdk-no-op/    # Release 空实现模块
    └── demo-app/            # 验证 Demo（支持双 flavor 同机多 App 联调）
```

## 文档导航

- [通信协议规范 (docs/protocol.md)](docs/protocol.md)
- [PC Control API 集成规范 (docs/control-api.md)](docs/control-api.md)

## 快速开始

### 1. 启动 PC Sidecar 守护进程与 Web 调试台
```bash
cd pc
cargo run -p adbcom-daemon -- --listen 0.0.0.0:9527
```
启动后访问 `http://127.0.0.1:9527/` 即可打开内置 Web 调试台；外部 PC 项目（Electron / Python / Go 等）可直接对接 `http://127.0.0.1:9527/api/v1` 与 `ws://127.0.0.1:9527/api/v1/control`。

### 2. 运行双端单元测试与集成测试
```bash
# Rust 核心库 + Daemon 全量测试
cargo test --manifest-path pc/Cargo.toml --workspace

# Android SDK 单元测试 + Release no-op 校验
./android/gradlew -p android :adbcom-sdk:testDebugUnitTest :demo-app:assembleAppADebug :demo-app:assembleAppBDebug :demo-app:assembleAppARelease
```

## 开发路线图

- [x] **Phase 0**：协议定稿、Control API 规范与 Monorepo 脚手架
- [x] **Phase 1**：Rust 核心库 (`adbcom-core`) + 协议单测 + ADB 链路打通
- [x] **Phase 2**：Android SDK (`adbcom-sdk` / `no-op`) + 多 App Demo 端到端联调
- [x] **Phase 3**：PC Sidecar Daemon + 本地 Control API + 内置极简 Web 调试台
- [x] **Phase 4**：局域网 WebSocket 链路 + 多链路自动合并与断线无感切换

## License

[MIT](LICENSE)
