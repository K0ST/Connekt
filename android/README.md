# connekt Android Side (Kotlin Gradle Project)

本目录将在 **Phase 2** 与 **Phase 4** 中初始化为 Kotlin Android Gradle 工程，包含：

- `connekt-sdk`：Android 正式通信 SDK（纯 Kotlin，无 NDK 依赖）。
- `connekt-sdk-no-op`：Release 构造空实现模块，确保线上包零侵入、零体积增加。
- `demo-app`：验证用 Demo App（支持配置 `appA` / `appB` 两个 flavor，可安装在同一台非 Root 手机上直接验证单机多 App 同时在线与互传）。
