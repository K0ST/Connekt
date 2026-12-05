# connekt PC Side (Rust Workspace)

本目录将在 **Phase 1** 与 **Phase 3** 中初始化为 Rust Workspace，包含：

- `connekt-core`：纯净的异步核心库（无 GUI/CLI 依赖），提供 `Transport` / `Connection` 抽象、二进制帧协议、`PeerRegistry` 与 `HubRouter`。
- `connekt-daemon`：单文件 Sidecar 守护进程，提供本地 HTTP + WebSocket Control API（参见 [docs/control-api.md](../docs/control-api.md)）及内置极简 Web 调试台。
