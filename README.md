# AdbCom

**AdbCom** 是一个面向 PC ↔ 多台 Android 设备（以及单台设备内多个 App）的**业务无关、零拷贝、多链路双向通信基础库与守护进程**。

默认通过 **ADB 反向隧道**（直连本机 ADB Server `127.0.0.1:5037`，零 Root、不阻塞正常 `adb logcat`）传输数据，并将底层链路完整抽象，原生支持 **局域网 WebSocket** 与 **公网中继 WSS** 扩展；同一 App 同时通过 USB 与 LAN 接入时自动合并去重，拔线秒级无感切换。

![AdbCom Live Hub Topology](docs/assets/web-topology.png)

## 核心特性

- **三种正交通信原语（跨 Rust / Kotlin / TypeScript / Python 完全对称）**：
  - **单向消息（`post` / `send` ↔ `onMessage`）**：支持单播、**一对多子集组播**（`["peerA", "peerB"]`）与全量广播（`Target.ALL` / `"*"`），单帧上行 + Hub 零拷贝 `Bytes` 扇出。
  - **请求-响应 RPC（`request` / `requestAsync` ↔ `onRequest`）**：带 `req_id` 关联与超时控制，支持 PC ↔ App 与 App A ↔ App B 跨端互调。
  - **零拷贝多路复用实时流（`openStream` ↔ `onStream`）**：0-RTT 建流 + `meta` 元数据 + **64 KiB 自动切片** + **`STREAM_CHUNK` 零 JSON 头** + 每流独立有界缓冲；支持并发多流交错、1 对多组播推流，以及接收端检查 `meta` 后主动 **`stream.reject(reason)`** 提前拒收（组播单点拒收不影响其他接收端）。
- **多设备、多 App、多链路热切**：
  - `AdbTransport`（优先级 100）：每设备独立回环端口 `reverse:forward:tcp`，同一台手机可同时运行多个集成 SDK 的 App。
  - `LanWsTransport`（优先级 50）：UDP 自动发现或手动 URL 连接；双链路并存时按优先级选路，拔掉 USB 自动热切 LAN。
- **开箱即用的跨语言集成与可视化调试台**：
  - **PC 侧（Rust）**：核心库 `adbcom-core`（供 Rust/Tauri 嵌入）+ 单文件 Sidecar `adbcom-daemon`（HTTP REST + 支持二进制流帧的 WS Control API + 内置 Live Topology & API Studio 调试台）。
  - **跨语言薄客户端**：零依赖 TypeScript（`@adbcom/client`）与 Python 3.9+（纯标准库 `adbcom`），均自带 Sidecar 生命周期托管。
  - **Android 侧（Kotlin）**：无 NDK 依赖的 `adbcom-sdk`（支持零配置自动初始化），配套 `adbcom-sdk-no-op` 实现 Release 零侵入剥离。

## 界面预览

| Web Debugger — `openStream()` 二进制流式推送 | Web Debugger — `meta` 策略触发实时 `STREAM_REJECTED` |
| :---: | :---: |
| ![Web OpenStream](docs/assets/web-stream-studio.png) | ![Web Stream Rejected](docs/assets/web-stream-reject.png) |

| Android Demo — 实时多设备拓扑图 | Android Demo — `onStream()` 实时过滤与流式吞吐 |
| :---: | :---: |
| <img src="docs/assets/android-topology.png" width="320" alt="Android Topology" /> | <img src="docs/assets/android-stream.png" width="320" alt="Android Stream" /> |

<details>
<summary>架构示意图（点击展开）</summary>

![AdbCom Architecture](docs/assets/architecture.svg)

</details>

## 仓库目录结构

```text
adbcom/
├── .github/workflows/
│   └── ci.yml               # GitHub Actions 全栈 CI（Rust + TS + Python + Android）
├── docs/
│   ├── protocol.md          # 字节级双端通信协议规范（含组播与零拷贝多路复用流）
│   ├── control-api.md       # PC 守护进程 HTTP + 二进制 WS Control API 规范
│   ├── design-system.md     # Web 与 Android 统一设计系统规范
│   └── assets/              # 架构图、品牌图标与界面截图
├── pc/                      # Rust Workspace
│   ├── adbcom-core/         # 核心库：Transport、帧编解码、PeerRegistry、HubRouter、StreamTable
│   └── adbcom-daemon/       # Sidecar 守护进程 + Control API + 内置 Web 调试台
├── clients/                 # 零依赖跨语言 PC 客户端 SDK
│   ├── ts/                  # TypeScript / Node.js / Electron / Browser + Sidecar 托管
│   └── python/              # Python 3.9+ 纯标准库客户端 + Sidecar 托管
├── android/                 # Kotlin Gradle 工程
│   ├── adbcom-sdk/          # Android 正式 SDK（含完整 JVM 单元测试）
│   ├── adbcom-sdk-no-op/    # Release 空实现模块
│   └── demo-app/            # 交互式 Demo（支持 appA / appB 同机双 App 联调）
└── tools/
    └── check-all.sh         # 本地一键全栈校验脚本
```

## 文档导航

- [通信协议规范 (docs/protocol.md)](docs/protocol.md)
- [PC Control API 集成规范 (docs/control-api.md)](docs/control-api.md)
- [TypeScript SDK 文档 (clients/ts/README.md)](clients/ts/README.md)
- [Python SDK 文档 (clients/python/README.md)](clients/python/README.md)

## 快速开始

### 1. Android 侧接入（零代码自动初始化）
```kotlin
dependencies {
    debugImplementation("com.adbcom:adbcom-sdk:0.1.0")
    releaseImplementation("com.adbcom:adbcom-sdk-no-op:0.1.0")
}
```
```kotlin
// 1) 单向消息（支持单目标、多目标子集、Target.ALL）
Adbcom.channel("network").post("""{"url":"/api/user","status":200}""")
Adbcom.channel("notice").send("sync", to = listOf(Target.PC, otherPeerId))

// 2) 请求-响应 RPC
val reply = Adbcom.channel("echo").request("hello", to = Target.PC)
val sub = Adbcom.channel("echo").onRequest { req -> Payload.of("ok:${req.text}") }

// 3) 零拷贝多路复用实时流（支持 meta 过滤与提前 reject）
val meta = mapOf("mime" to "image/png")
Adbcom.channel("files").openStream(to = Target.PC, meta = meta).use { s ->
    s.writeFrom(file.inputStream()) // 自动 64 KB 零 JSON 分片，恒定 O(1) 内存
}

Adbcom.channel("files").onStream { stream ->
    if (stream.meta["mime"] == "video/mp4") {
        stream.reject("video/mp4 rejected")
        return@onStream
    }
    stream.readTo(outFile.outputStream())
}

// 4) 运行期切换局域网（自动与 USB 合并、拔线无感切换）
Adbcom.transports.connectLan("ws://192.168.1.10:9527/ws")
```

### 2. PC 侧集成（TypeScript / Python / 独立 Daemon）
- **TypeScript / Node / Electron**：
  ```ts
  import { spawnDaemon, Target } from "@adbcom/client/sidecar";

  const daemon = await spawnDaemon({ binaryPath: "./adbcom-daemon" });
  const { client } = daemon;

  await client.channel("notice").send([peerA, peerB], "group-sync");
  const s = client.channel("files").openStream(peerA, { mime: "image/png" });
  await s.write(pngBytes);
  s.close();
  ```
- **Python 3.9+**：
  ```python
  from adbcom import spawn_daemon

  with spawn_daemon(binary_path="./adbcom-daemon") as daemon:
      client = daemon.client
      client.channel("notice").send([peer_a, peer_b], "group-sync")
      with client.channel("files").open_stream(peer_a, {"mime": "image/png"}) as s:
          s.write(png_bytes)
  ```
- **启动守护进程与内置 Web 调试台**：
  ```bash
  cargo run --manifest-path pc/Cargo.toml -p adbcom-daemon -- --listen 0.0.0.0:9527
  ```
  浏览器打开 `http://127.0.0.1:9527/` 即可使用 Live Hub Topology 与交互式 API Studio。

### 3. 一键全栈测试与规范检查
```bash
./tools/check-all.sh
```
包含：全仓源码纯 ASCII 校验、Web JS 语法检查、Rust Workspace 全部 31 项单测/集成测试（含 8 MiB 流式吞吐与并发多路复用测试）、TypeScript & Python Sidecar 集成测试、Android SDK 17 项 JVM 单测、`adbcom-sdk-no-op` Release 编译以及 `demo-app` Debug/Release 打包验证。

## License

[MIT](LICENSE)
