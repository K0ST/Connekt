# Interactive Demos

Isolated reference apps live under [`examples/`](https://github.com/K0ST/Connekt/tree/main/examples) and share **five real-time cross-platform scenes** running simultaneously across **PC Web Debugger**, **iOS Native**, **Android Native**, and **Mobile Web H5**:

1. **Live Topology, RPC & Instant Theme Sync** — Live 4-node topology graph, bidirectional `Request / Response` ping/echo, and instant Dark / Light theme broadcast across every connected screen.
2. **Zero-Copy File Drop** — Bidirectional 64 KiB raw binary file streaming (`PC ↔ iOS / Android / Web`) with live throughput telemetry.
3. **Live Video Broadcast** — 24fps real-time video frame streaming fanned out from PC to iOS, Android, and Web H5 simultaneously.
4. **Ember Arena (4-Player)** — 60fps real-time cross-platform space shooter with live touch joysticks, synchronized timers, and explosions over USB & LAN.
5. **Neon Pong (4-Wall Rally)** — Each device defends one glowing wall of the same court (PC Top · iOS Right · Android Left · Web Bottom) with Power Smash haptics.

## Native Mobile Showcase

<MobileShowcase />

## Reference Apps

- **[`examples/web-demo`](https://github.com/K0ST/Connekt/tree/main/examples/web-demo)** — PC Web Debugger (`/`) and zero-install H5 Companion (`/m`).
- **[`examples/android-demo`](https://github.com/K0ST/Connekt/tree/main/examples/android-demo)** — Jetpack Compose app with side-by-side `appA` / `appB` flavors on a single unrooted phone.
- **[`examples/ios-demo`](https://github.com/K0ST/Connekt/tree/main/examples/ios-demo)** — Native SwiftUI app (`ConnektDemo.xcodeproj`) over `usbmuxd` USB and LAN/Bonjour.

## Run Locally

```bash
git clone https://github.com/K0ST/Connekt.git
cd Connekt

make server         # Hub + Web Debugger (http://127.0.0.1:9527 and /m)
make demo-android   # Install Android demo apps (appA & appB) via ADB
make demo-ios       # Open iOS demo in Xcode (or `make ios-sim` for Simulator)
```

::: tip Try Android Demo Without Building
Prebuilt `connekt-demo-android-appA` and `appB` APKs are attached to every [GitHub Release](https://github.com/K0ST/Connekt/releases/latest).
:::
