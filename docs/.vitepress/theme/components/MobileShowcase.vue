<script setup lang="ts">
import hubDark from '../../../assets/screenshots/ios-hub-dark.png'
import hubLight from '../../../assets/screenshots/ios-hub-light.png'
import fileDrop from '../../../assets/screenshots/ios-file-drop.png'
import neonPong from '../../../assets/screenshots/ios-neon-pong.png'
import apiDocs from '../../../assets/screenshots/ios-api-docs.png'
</script>

<template>
  <div class="ck-phone-grid">
    <div class="ck-phone-card">
      <img class="ck-only-light" :src="hubLight" alt="Connekt iOS Live Topology (Light)" />
      <img class="ck-only-dark" :src="hubDark" alt="Connekt iOS Live Topology (Dark)" />
      <div class="ck-phone-title">Live Topology</div>
      <div class="ck-phone-sub">Auto Dark / Light Sync</div>
    </div>
    <div class="ck-phone-card">
      <img :src="fileDrop" alt="Connekt iOS File Drop" />
      <div class="ck-phone-title">File Drop</div>
      <div class="ck-phone-sub">0-RTT Binary Streams</div>
    </div>
    <div class="ck-phone-card">
      <img :src="neonPong" alt="Connekt iOS Neon Pong" />
      <div class="ck-phone-title">Neon Pong</div>
      <div class="ck-phone-sub">4-Wall 60fps Sync</div>
    </div>
    <div class="ck-phone-card">
      <img :src="apiDocs" alt="Connekt iOS SDK API Docs" />
      <div class="ck-phone-title">In-App API Docs</div>
      <div class="ck-phone-sub">5-Language Reference</div>
    </div>
  </div>
</template>
