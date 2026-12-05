---
layout: home

hero:
  name: Connekt
  text: Zero-Config USB + LAN Cross-Device SDK
  tagline: High-efficiency, zero-root communication across PC, Android, iOS, and Web — with automatic USB-to-Wi-Fi failover, zero-copy multicast, and production No-Op builds.
  image:
    light: /logo-mark.svg
    dark: /logo-mark-dark.svg
    alt: Connekt Logo
  actions:
    - theme: brand
      text: Get Started
      link: /guide/getting-started
    - theme: alt
      text: API Reference
      link: /api
    - theme: alt
      text: Architecture
      link: /guide/architecture
    - theme: alt
      text: GitHub
      link: https://github.com/K0ST/Connekt

features:
  - icon: ⚡
    title: USB + LAN Hot-Standby Failover
    details: Bridges Android (ADB reverse) and iOS (usbmuxd) over USB, merges optional LAN WebSockets (UDP / Bonjour), and fails over seamlessly on unplug.
  - icon: 🔀
    title: Zero-Copy Multicast & P2P Relay
    details: Target a single peer, a subset [peerA, peerB], or "*". The Rust Hub fans out with zero payload copies and relays P2P across Android, iOS, and Web.
  - icon: 🧩
    title: Multi-App Safe, Zero Root
    details: Works on unrooted devices without interfering with adb logcat or Android Studio. Multiple apps on the same phone connect side-by-side.
  - icon: 📦
    title: Pure Production No-Op Builds
    details: Ship connekt-sdk-no-op (Android) and ConnektNoOp (iOS) in release builds — identical API surface, zero permissions, zero runtime overhead.
  - icon: 🌐
    title: Five Languages, Zero Bloat
    details: Zero-dependency SDKs for Swift, TypeScript, and Python, pure Kotlin for Android, and an async Rust core (connekt-core) you can embed or run as a sidecar.
  - icon: 🛠️
    title: Built for Dev, Debug & Production
    details: Includes a standalone Web Debugger, zero-install H5 Companion (/m), and a clean headless Sidecar binary for Electron, CLIs, and automated QA rigs.
---

<HomeShowcase />
