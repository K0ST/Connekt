<script setup lang="ts">
import ThemeDiagram from './ThemeDiagram.vue'
import MobileShowcase from './MobileShowcase.vue'
</script>

<template>
  <section class="ck-home-section">
    <div class="ck-section-kicker">PUBLISHED ON ALL 5 REGISTRIES · v0.1.0</div>
    <h2 class="ck-section-title">One protocol. Every platform. Zero glue code.</h2>
    <p class="ck-section-desc">
      Connekt breaks down communication barriers across PC, Android, iOS, and Web — letting your apps exchange messages,
      correlated requests, and high-throughput binary streams through one unified SDK.
    </p>

    <div class="ck-registry-bar">
      <a class="ck-pill" href="https://central.sonatype.com/artifact/dev.mobra.connekt/connekt-sdk" target="_blank" rel="noreferrer">
        <span class="ck-pill-tag">Android</span>
        dev.mobra.connekt:connekt-sdk
      </a>
      <a class="ck-pill" href="https://github.com/K0ST/Connekt" target="_blank" rel="noreferrer">
        <span class="ck-pill-tag">iOS</span>
        SwiftPM · Connekt
      </a>
      <a class="ck-pill" href="https://www.npmjs.com/package/@connekt/client" target="_blank" rel="noreferrer">
        <span class="ck-pill-tag">npm</span>
        @connekt/client
      </a>
      <a class="ck-pill" href="https://pypi.org/project/connekt/" target="_blank" rel="noreferrer">
        <span class="ck-pill-tag">PyPI</span>
        connekt
      </a>
      <a class="ck-pill" href="https://crates.io/crates/connekt-core" target="_blank" rel="noreferrer">
        <span class="ck-pill-tag">Rust</span>
        connekt-core
      </a>
    </div>

    <ThemeDiagram name="hero" />
  </section>

  <section class="ck-home-section">
    <div class="ck-section-kicker">UNPLUG-PROOF CONNECTIVITY</div>
    <h2 class="ck-section-title">USB speed when tethered. Wi-Fi failover on unplug.</h2>
    <p class="ck-section-desc">
      Android (<code>ADB reverse</code>) and iOS (<code>usbmuxd</code>) bridge automatically over USB with zero root access.
      When LAN hot-standby is enabled, unplugging the cable shifts traffic onto Wi-Fi with zero dropped sessions.
    </p>
    <ThemeDiagram name="failover" />
  </section>

  <section class="ck-home-section">
    <div class="ck-section-kicker">THREE ORTHOGONAL PRIMITIVES</div>
    <h2 class="ck-section-title">Learn the API once, use it in five languages.</h2>
    <div class="ck-primitives-grid">
      <div class="ck-prim-card">
        <span class="ck-prim-badge">1 · FIRE &amp; FORGET</span>
        <h3>Messages</h3>
        <p>Unidirectional text or binary delivery to a single peer, a subset array, or <code>*</code> broadcast with zero-copy Hub fan-out.</p>
        <div class="ck-prim-api">channel("x").post(...) / onMessage</div>
      </div>
      <div class="ck-prim-card">
        <span class="ck-prim-badge">2 · BIDIRECTIONAL RPC</span>
        <h3>Request / Response</h3>
        <p>Correlated async RPC with per-call timeouts and typed errors across PC, Android, iOS, and Web in either direction.</p>
        <div class="ck-prim-api">channel("x").request(...) / onRequest</div>
      </div>
      <div class="ck-prim-card">
        <span class="ck-prim-badge">3 · 0-RTT CHUNKED</span>
        <h3>Binary Streams</h3>
        <p>Raw binary streaming with JSON metadata headers, backpressure, multicast fan-out, and instant early <code>reject()</code> / <code>cancel()</code>.</p>
        <div class="ck-prim-api">channel("x").openStream(...) / onStream</div>
      </div>
    </div>
  </section>

  <section class="ck-home-section" style="margin-bottom: 64px;">
    <div class="ck-section-kicker">NATIVE REFERENCE APPS</div>
    <h2 class="ck-section-title">Battle-tested across real iOS, Android, Web &amp; PC hardware.</h2>
    <p class="ck-section-desc">
      Explore five live cross-platform scenes — Live Topology, File Drop, 24fps Live Video Broadcast, 4-Player Ember Arena,
      and 4-Wall Neon Pong — sharing one unified design system.
    </p>
    <MobileShowcase />
  </section>
</template>
