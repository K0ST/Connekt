<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'

type LinkMode = 'usb' | 'wifi'

const androidLink = ref<LinkMode>('usb')
const iosLink = ref<LinkMode>('wifi')

const usbCount = computed(() => (androidLink.value === 'usb' ? 1 : 0) + (iosLink.value === 'usb' ? 1 : 0))
const wifiCount = computed(() => (androidLink.value === 'wifi' ? 1 : 0) + (iosLink.value === 'wifi' ? 1 : 0))

let androidTimer: ReturnType<typeof setTimeout> | null = null
let iosTimer: ReturnType<typeof setTimeout> | null = null

function scheduleAndroid() {
  const delay = androidLink.value === 'usb' ? 5600 : 3900
  androidTimer = setTimeout(() => {
    androidLink.value = androidLink.value === 'usb' ? 'wifi' : 'usb'
    scheduleAndroid()
  }, delay)
}

function scheduleIos() {
  const delay = iosLink.value === 'usb' ? 4800 : 3400
  iosTimer = setTimeout(() => {
    iosLink.value = iosLink.value === 'usb' ? 'wifi' : 'usb'
    scheduleIos()
  }, delay)
}

onMounted(() => {
  if (typeof window === 'undefined') return
  if (window.matchMedia('(prefers-reduced-motion: reduce)').matches) return
  scheduleIos()
  scheduleAndroid()
})

onUnmounted(() => {
  if (androidTimer) clearTimeout(androidTimer)
  if (iosTimer) clearTimeout(iosTimer)
})
</script>

<template>
  <div class="ck-schematic-frame">
    <span class="ck-tick tl" aria-hidden="true" />
    <span class="ck-tick tr" aria-hidden="true" />
    <span class="ck-tick bl" aria-hidden="true" />
    <span class="ck-tick br" aria-hidden="true" />

    <svg
      class="ck-schematic-svg"
      viewBox="0 0 1120 290"
      xmlns="http://www.w3.org/2000/svg"
      role="img"
      aria-label="Illustrative animation showing Android, iOS, and Web peers routing through connekt-hub over USB, optional Wi-Fi handover, and WebSocket"
    >
      <defs>
        <linearGradient id="ck-hub-grad" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stop-color="var(--ck-svg-hub-top)" />
          <stop offset="100%" stop-color="var(--ck-svg-hub-bot)" />
        </linearGradient>
        <filter id="ck-glow-ember" x="-40%" y="-40%" width="180%" height="180%">
          <feGaussianBlur stdDeviation="2.4" result="b" />
          <feMerge>
            <feMergeNode in="b" />
            <feMergeNode in="SourceGraphic" />
          </feMerge>
        </filter>
        <filter id="ck-glow-cyan" x="-40%" y="-40%" width="180%" height="180%">
          <feGaussianBlur stdDeviation="2.4" result="b" />
          <feMerge>
            <feMergeNode in="b" />
            <feMergeNode in="SourceGraphic" />
          </feMerge>
        </filter>
      </defs>

      <!-- DEVICE 1: ANDROID (Independent USB / Wi-Fi link) -->
      <g class="ck-dev-link" :data-link="androidLink">
        <path class="ck-trace-usb" d="M 232 58 H 346 L 382 94 H 460" />
        <path class="ck-trace-wifi" d="M 232 75 H 336 L 368 107 H 460" />
        <path class="ck-pulse-usb ck-on-usb" d="M 232 58 H 346 L 382 94 H 460" />
        <path class="ck-pulse-wifi ck-on-wifi" d="M 232 75 H 336 L 368 107 H 460" />
        <text class="ck-svg-lbl ck-lbl-usb ck-on-usb" x="248" y="48">ADB &middot; USB</text>
        <text class="ck-svg-lbl ck-lbl-wifi ck-on-wifi" x="248" y="92">LAN &middot; WI-FI</text>

        <g class="ck-node-group" transform="translate(42, 32)">
          <rect class="ck-svg-node" width="190" height="56" rx="2" />
          <line class="ck-node-sheen" x1="1" y1="1" x2="189" y2="1" />
          <use href="#si-android" x="16" y="18" width="19" height="19" class="ck-brand-fill" />
          <text class="ck-svg-title" x="48" y="26">Android</text>
          <text class="ck-svg-sub" x="48" y="43">dev.mobra.connekt</text>
          <rect class="ck-port-usb ck-on-usb" x="187" y="23" width="6" height="6" />
          <rect class="ck-port ck-on-wifi" x="187" y="23" width="6" height="6" />
          <rect class="ck-port-wifi ck-on-wifi" x="187" y="40" width="6" height="6" />
        </g>
      </g>

      <!-- DEVICE 2: iOS & macOS (Independent USB / Wi-Fi link) -->
      <g class="ck-dev-link" :data-link="iosLink">
        <path class="ck-trace-usb" d="M 232 142 H 460" />
        <path class="ck-trace-wifi" d="M 232 158 H 460" />
        <path class="ck-pulse-usb d2 ck-on-usb" d="M 232 142 H 460" />
        <path class="ck-pulse-wifi d2 ck-on-wifi" d="M 232 158 H 460" />
        <text class="ck-svg-lbl ck-lbl-usb ck-on-usb" x="248" y="132">USBMUXD &middot; USB</text>
        <text class="ck-svg-lbl ck-lbl-wifi ck-on-wifi" x="248" y="174">BONJOUR &middot; WI-FI</text>

        <g class="ck-node-group" transform="translate(42, 118)">
          <rect class="ck-svg-node" width="190" height="56" rx="2" />
          <line class="ck-node-sheen" x1="1" y1="1" x2="189" y2="1" />
          <use href="#si-apple" x="17" y="18" width="18" height="18" class="ck-brand-fill" />
          <text class="ck-svg-title" x="48" y="26">iOS &amp; macOS</text>
          <text class="ck-svg-sub" x="48" y="43">Swift &middot; Connekt</text>
          <rect class="ck-port-usb ck-on-usb" x="187" y="21" width="6" height="6" />
          <rect class="ck-port ck-on-wifi" x="187" y="21" width="6" height="6" />
          <rect class="ck-port-wifi ck-on-wifi" x="187" y="37" width="6" height="6" />
        </g>
      </g>

      <!-- DEVICE 3: WEB / H5 -->
      <g>
        <path class="ck-trace-host" d="M 232 232 H 346 L 382 196 H 460" />
        <path class="ck-pulse-ws" d="M 232 232 H 346 L 382 196 H 460" />
        <text class="ck-svg-lbl" x="248" y="222">WEBSOCKET</text>
        <g class="ck-node-group" transform="translate(42, 204)">
          <rect class="ck-svg-node" width="190" height="56" rx="2" />
          <line class="ck-node-sheen" x1="1" y1="1" x2="189" y2="1" />
          <use href="#lu-globe" x="17" y="19" width="18" height="18" class="ck-brand-stroke" />
          <text class="ck-svg-title" x="48" y="26">Web / H5</text>
          <text class="ck-svg-sub" x="48" y="43">@connekt/client/peer</text>
          <rect class="ck-port" x="187" y="25" width="6" height="6" />
        </g>
      </g>

      <!-- RIGHT HOST TRACES -->
      <path class="ck-trace-host" d="M 660 94 H 738 L 774 58 H 888" />
      <path class="ck-trace-host" d="M 660 144 H 888" />
      <path class="ck-trace-host" d="M 660 196 H 738 L 774 232 H 888" />

      <path class="ck-pulse-host" d="M 660 94 H 738 L 774 58 H 888" />
      <path class="ck-pulse-host d2" d="M 660 144 H 888" />
      <path class="ck-pulse-host d3" d="M 660 196 H 738 L 774 232 H 888" />

      <text class="ck-svg-lbl" x="774" y="48">CONTROL API</text>
      <text class="ck-svg-lbl" x="774" y="134">SIDECAR</text>
      <text class="ck-svg-lbl" x="774" y="222">EMBEDDED</text>

      <!-- CENTER: CONNEKT HUB DIE -->
      <g transform="translate(460, 74)">
        <rect class="ck-hub-box" width="200" height="142" rx="2" />
        <line class="ck-node-sheen" x1="1" y1="1" x2="199" y2="1" />
        <rect x="8" y="8" width="184" height="126" rx="1" fill="none" stroke="var(--ck-line)" stroke-width="1" />
        <g transform="translate(154, 18) scale(0.42)" opacity="0.16" fill="none" stroke="var(--ck-text-1)" stroke-width="4.2">
          <rect x="10" y="22" width="44" height="20" rx="10" transform="rotate(45 32 32)" />
          <rect x="10" y="22" width="44" height="20" rx="10" transform="rotate(-45 32 32)" stroke="var(--ck-ember)" />
        </g>
        <path class="ck-hub-corner" d="M 0 13 V 0 H 13" />
        <path class="ck-hub-corner" d="M 187 0 H 200 V 13" />
        <path class="ck-hub-corner" d="M 0 129 V 142 H 13" />
        <path class="ck-hub-corner" d="M 187 142 H 200 V 129" />

        <text class="ck-hub-title" x="100" y="54">connekt-hub</text>
        <text class="ck-hub-sub" x="100" y="74">MERGE &middot; MULTICAST &middot; RELAY</text>
        <line x1="20" y1="92" x2="180" y2="92" stroke="var(--ck-line)" stroke-width="1" />
        <text class="ck-hub-telemetry" x="100" y="116">
          <template v-if="usbCount > 0">
            <tspan class="u">{{ usbCount }} USB</tspan>
            <tspan> &middot; </tspan>
          </template>
          <template v-if="wifiCount > 0">
            <tspan class="w">{{ wifiCount }} WI-FI</tspan>
            <tspan> &middot; </tspan>
          </template>
          <tspan>1 WS</tspan>
        </text>

        <rect class="ck-port" x="-3" y="119" width="6" height="6" />
        <rect class="ck-port" x="197" y="17" width="6" height="6" />
        <rect class="ck-port" x="197" y="67" width="6" height="6" />
        <rect class="ck-port" x="197" y="119" width="6" height="6" />
      </g>

      <!-- Hub-side active port pads -->
      <rect class="ck-port-usb ck-port-fade" :opacity="androidLink === 'usb' ? 1 : 0" x="457" y="91" width="6" height="6" />
      <rect class="ck-port-wifi ck-port-fade" :opacity="androidLink === 'wifi' ? 1 : 0" x="457" y="104" width="6" height="6" />
      <rect class="ck-port-usb ck-port-fade" :opacity="iosLink === 'usb' ? 1 : 0" x="457" y="139" width="6" height="6" />
      <rect class="ck-port-wifi ck-port-fade" :opacity="iosLink === 'wifi' ? 1 : 0" x="457" y="155" width="6" height="6" />

      <!-- RIGHT NODES: Host SDKs -->
      <g class="ck-node-group" transform="translate(888, 32)">
        <rect class="ck-svg-node" width="190" height="56" rx="2" />
        <line class="ck-node-sheen" x1="1" y1="1" x2="189" y2="1" />
        <use href="#si-typescript" x="18" y="19" width="17" height="17" class="ck-brand-fill" />
        <text class="ck-svg-title" x="48" y="26">TypeScript</text>
        <text class="ck-svg-sub" x="48" y="43">Node / Electron</text>
        <rect class="ck-port" x="-3" y="23" width="6" height="6" />
      </g>

      <g class="ck-node-group" transform="translate(888, 118)">
        <rect class="ck-svg-node" width="190" height="56" rx="2" />
        <line class="ck-node-sheen" x1="1" y1="1" x2="189" y2="1" />
        <use href="#si-python" x="18" y="19" width="18" height="18" class="ck-brand-fill" />
        <text class="ck-svg-title" x="48" y="26">Python</text>
        <text class="ck-svg-sub" x="48" y="43">Automation &amp; QA</text>
        <rect class="ck-port" x="-3" y="23" width="6" height="6" />
      </g>

      <g class="ck-node-group" transform="translate(888, 204)">
        <rect class="ck-svg-node" width="190" height="56" rx="2" />
        <line class="ck-node-sheen" x1="1" y1="1" x2="189" y2="1" />
        <use href="#si-rust" x="16" y="17" width="21" height="21" class="ck-brand-fill" />
        <text class="ck-svg-title" x="48" y="26">Rust</text>
        <text class="ck-svg-sub" x="48" y="43">connekt-core</text>
        <rect class="ck-port" x="-3" y="25" width="6" height="6" />
      </g>
    </svg>

    <div class="ck-schematic-foot">
      <span>ILLUSTRATIVE ANIMATION &middot; ZERO ROOT &middot; MULTI-APP SAFE &middot; OPTIONAL WI-FI HANDOVER</span>
      <div class="ck-legend">
        <span class="ck-legend-item ck-legend-usb"><svg><use href="#lu-usb" /></svg>USB</span>
        <span class="ck-legend-item ck-legend-wifi"><svg><use href="#lu-wifi" /></svg>WI-FI</span>
        <span class="ck-legend-item ck-legend-ws"><svg><use href="#lu-globe" /></svg>WEBSOCKET</span>
      </div>
    </div>
  </div>
</template>
