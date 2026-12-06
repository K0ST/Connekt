<script setup lang="ts">
import { withBase } from 'vitepress'

// Each branch starts at the hub and ends under its platform tile.
const platforms = [
  { name: 'Android', icon: 'si-android', x: 134, y: 129, route: 'M260 217 230 200H195L134 165V147', mobile: true },
  { name: 'iOS', icon: 'si-apple', x: 563, y: 108, route: 'M438 219 470 201V170L563 117', mobile: true },
  { name: 'Desktop', icon: 'ck-terminal', x: 127, y: 364, route: 'M267 317 217 345H164L127 366' },
  { name: 'Web', icon: 'lu-globe', x: 559, y: 363, route: 'M438 319 463 333H506L559 363' },
]
</script>

<template>
  <svg class="ck-schematic" viewBox="0 0 700 492" role="img"
    aria-label="Android, iOS, desktop and web apps connected through one Hub. The phones switch between USB and Wi-Fi.">
    <defs>
      <linearGradient id="ck-metal" x2=".24" y2="1">
        <stop stop-color="var(--tile-light)" /><stop offset="1" stop-color="var(--tile)" />
      </linearGradient>
      <linearGradient id="ck-edge">
        <stop stop-color="var(--edge)" /><stop offset=".04" stop-color="var(--edge-light)" />
        <stop offset=".48" stop-color="var(--edge)" /><stop offset=".53" stop-color="var(--edge-dark)" />
        <stop offset=".96" stop-color="var(--edge)" /><stop offset="1" stop-color="var(--edge-light)" />
      </linearGradient>
      <linearGradient id="ck-top" x1=".12" x2=".77" y2="1">
        <stop stop-color="#55585e" /><stop offset=".43" stop-color="#303136" />
        <stop offset="1" stop-color="#18191c" />
      </linearGradient>
      <linearGradient id="ck-coreside">
        <stop stop-color="#111214" /><stop offset=".03" stop-color="#343539" />
        <stop offset=".43" stop-color="#242427" /><stop offset=".48" stop-color="#373739" />
        <stop offset=".51" stop-color="#101012" /><stop offset=".94" stop-color="#08090b" />
        <stop offset="1" stop-color="#252629" />
      </linearGradient>
      <linearGradient id="ck-fire">
        <stop stop-color="#eb3d05" /><stop offset=".24" stop-color="#ff6b18" />
        <stop offset=".49" stop-color="#ffbe69" /><stop offset=".55" stop-color="#ff7620" />
        <stop offset="1" stop-color="#ff4600" />
      </linearGradient>
      <filter id="ck-shadow" x="-50%" y="-80%" width="200%" height="300%">
        <feGaussianBlur stdDeviation="11" />
      </filter>
      <filter id="ck-halo" x="-50%" y="-80%" width="200%" height="300%">
        <feGaussianBlur stdDeviation="5" />
      </filter>
      <pattern id="ck-grid" width="42" height="24" patternUnits="userSpaceOnUse">
        <circle cx="1" cy="1" r="1" fill="currentColor" />
        <circle cx="22" cy="13" r="1" fill="currentColor" />
      </pattern>
      <radialGradient id="ck-fade">
        <stop offset=".42" stop-color="white" /><stop offset="1" stop-color="black" />
      </radialGradient>
      <mask id="ck-field"><ellipse cx="350" cy="248" rx="368" ry="246" fill="url(#ck-fade)" /></mask>
      <path id="ck-face" d="M-127-12 -21-72 Q0-84 21-72L127-12 Q148 0 127 12L21 72 Q0 84-21 72L-127 12 Q-148 0-127-12Z" />
      <path id="ck-side" d="M-137.5 0V22Q-137.5 28-127 34L-21 94Q0 106 21 94L127 34Q137.5 28 137.5 22V0Z" />
      <path id="ck-rim" d="M-137.5 0Q-137.5 6-127 12L-21 72Q0 84 21 72L127 12Q137.5 6 137.5 0" />
      <path id="ck-plus" d="M-5 0H5M0-5V5" stroke="currentColor" />
      <symbol id="ck-terminal" viewBox="0 0 24 24">
        <rect x="1" y="3.5" width="22" height="17" rx="3" />
        <path d="m6 9 3 3-3 3m6 0h5" fill="none" stroke="var(--tile-light)" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" />
      </symbol>
    </defs>

    <!-- Light registration marks and traces on the same isometric plane as the chip. -->
    <g mask="url(#ck-field)">
      <rect width="700" height="492" fill="url(#ck-grid)" opacity=".19" />
      <g fill="none" stroke="var(--trace)" stroke-width=".9">
        <path d="M-32 260 353 40 720 250M-32 283 353 63 720 273M-20 242 351 454 720 243M-20 219 351 431 720 220" />
        <path d="m-12 65 728 416M-12 484 717 67M-12 89 686 488M-19 461 722 38" stroke-dasharray="4 5" />
        <path d="m1 276 88-50h33l30-17m-151 75 90-51h30l26-15M700 272l-90-51h-22l-43-24V172M700 284l-97-55h-20l-47-27v-25" />
        <path d="M351 486v-60l-47-27h-42l-38-22M362 486v-68l-49-28h-42l-31-18M338 0v87l-55 31h-31l-28 16M348 0v93l-57 33h-30l-31 18M479 395l-38-22h-21l-34 19v48" />
      </g>
      <g fill="var(--surface)" stroke="var(--trace-dark)" stroke-width="1.25">
        <circle v-for="[x, y] in [[152,209],[147,218],[545,172],[536,177],[224,377],[240,372],[224,134],[230,144],[479,395]]"
          :key="x" :cx="x" :cy="y" r="2.4" />
      </g>
    </g>
    <g color="var(--trace-dark)" fill="none">
      <use v-for="[x,y] in [[65,256],[349,50],[629,256],[348,441],[208,72],[487,430]]" :key="x" href="#ck-plus" :x="x" :y="y" />
    </g>
    <g v-for="(node, index) in platforms" :key="node.name" :class="{ 'ck-ios': node.name === 'iOS' }"
      fill="none" stroke-linecap="round" stroke-linejoin="round" :style="{ '--offset': index * -.54 + 's' }">
      <path :d="node.route" transform="translate(0 -9)" stroke="var(--trace)" stroke-width="1.2" />
      <path :d="node.route" stroke="var(--trace)" stroke-width="1.2" />
      <g :class="{ 'ck-usb': node.mobile }" stroke="var(--signal-color)">
        <path :d="node.route" opacity=".55" stroke-width="2" />
        <path :d="node.route" class="ck-signal" pathLength="100" />
        <g v-if="node.mobile" :transform="'translate(' + node.x + ' ' + (node.y - 58) + ')'">
          <path d="M-33 0h19m-15 0 4-5h5m-5 5 4 5h3m0-7 4 2-4 2" stroke-width="2" />
          <circle cx="-33" r="2.3" fill="var(--signal-color)" />
          <text x="-5" y="5">USB</text>
        </g>
      </g>
      <g v-if="node.mobile" class="ck-wifi" stroke="var(--wifi)">
        <g transform="translate(0 -9)">
          <path :d="node.route" opacity=".6" stroke-width="2" />
          <path :d="node.route" class="ck-signal" pathLength="100" />
        </g>
        <g :transform="'translate(' + node.x + ' ' + (node.y - 58) + ')'">
          <path d="M-41-4q9-8 18 0m-15 4q6-5 12 0m-9 4q3-2.6 6 0" stroke-width="2.4" />
          <circle cx="-32" cy="7" r="1.3" fill="var(--wifi)" />
          <text x="-16" y="5">Wi-Fi</text>
        </g>
      </g>
    </g>

    <g v-for="node in platforms" :key="node.icon" :transform="'translate(' + node.x + ' ' + node.y + ')'">
      <g transform="scale(.51)">
        <use href="#ck-face" y="41" fill="var(--shadow)" opacity=".28" filter="url(#ck-shadow)" />
        <use href="#ck-side" fill="url(#ck-edge)" stroke="var(--edge-dark)" />
        <use href="#ck-rim" y="18" fill="none" stroke="var(--edge-light)" stroke-width="1.5" />
        <use href="#ck-face" fill="url(#ck-metal)" stroke="var(--edge-dark)" stroke-width="1.5" />
        <use href="#ck-face" transform="scale(.957)" fill="none" stroke="var(--tile-light)" stroke-width="2.5" />
      </g>
      <g transform="matrix(.9 .51 -.9 .51 0 -1)">
        <use :href="'#' + node.icon" x="-26" y="-26" width="52" height="52"
          :class="node.name === 'Web' ? 'ck-outline-icon' : 'ck-solid-icon'" />
      </g>
      <text y="78" text-anchor="middle">{{ node.name }}</text>
    </g>

    <g transform="translate(351 212)">
      <use href="#ck-face" y="99" fill="var(--shadow)" opacity=".4" filter="url(#ck-shadow)" />
      <use href="#ck-face" y="88" fill="#08090c" opacity=".27" filter="url(#ck-halo)" />
      <g transform="translate(0 60)">
        <use href="#ck-side" fill="url(#ck-coreside)" />
        <use href="#ck-rim" y="19" fill="none" stroke="#595961" />
        <use href="#ck-face" fill="url(#ck-top)" stroke="#616064" />
        <g v-for="side in [-1, 1]" :key="side" :transform="'scale(' + side + ' 1)'">
          <path v-for="n in 14" :key="n" :d="'M' + (33 + n * 6) + ' ' + (69 - n * 3.4) + 'v11'" stroke="#09090a" stroke-width="2.7" />
        </g>
      </g>
      <g transform="translate(0 38) scale(.96)">
        <use href="#ck-side" fill="url(#ck-fire)" />
        <use href="#ck-face" fill="#ff6a16" />
        <use href="#ck-rim" y="15" stroke="#ff6b00" fill="none" stroke-width="9" filter="url(#ck-halo)" />
        <use href="#ck-rim" y="16" stroke="#ffcd7d" fill="none" stroke-width="2" />
      </g>
      <g transform="translate(0 24)">
        <use href="#ck-side" fill="url(#ck-coreside)" />
        <use href="#ck-rim" y="19" fill="none" stroke="#444345" />
        <use href="#ck-face" fill="#19191b" stroke="#626267" />
      </g>
      <use href="#ck-side" fill="url(#ck-coreside)" />
      <use href="#ck-rim" y="19" fill="none" stroke="#54545a" />
      <use href="#ck-face" fill="url(#ck-top)" stroke="#525358" stroke-width="1.5" />
      <use href="#ck-face" transform="scale(.969)" fill="none" stroke="#8d8e93" stroke-opacity=".5" />
      <use href="#ck-face" transform="scale(.89)" fill="none" stroke="#050507" stroke-opacity=".48" />
      <g v-for="side in [-1,1]" :key="side" :transform="'scale(' + side + ' 1)'">
        <circle cx="111" r="3.1" fill="#151519" stroke="#59595e" />
        <circle cx="111" r="1.4" fill="#67686c" />
      </g>
      <g transform="matrix(1 .565 -1 .565 0 0)">
        <image :href="withBase('/logo-mark-dark.svg')" x="-46" y="-46" width="92" height="92" />
      </g>
      <g transform="matrix(1 .565 0 1 -115 26)">
        <rect v-for="n in 3" :key="n" :x="n*8" y="1" width="4.5" height="4.5" rx="1.2" :fill="n === 1 ? '#ff7029' : '#73737b'" />
      </g>
      <g transform="matrix(1 -.565 0 1 63 53)">
        <rect x="-16" y="0" width="40" height="8" rx="4" fill="#070709" stroke="#49494e" />
        <rect x="-12" y="3" width="32" height="2" rx="1" fill="#77787e" />
      </g>
    </g>
  </svg>
</template>

<style scoped>
.ck-schematic {
  --tile-light: #fff;
  --tile: #eeeef0;
  --edge-light: #f6f6f8;
  --edge: #c9cacf;
  --edge-dark: #a3a5ab;
  --trace: #d2d4d7;
  --trace-dark: #a4a6ac;
  --shadow: #3e4046;
  width: 100%;
  height: auto;
  overflow: visible;
}
.dark .ck-schematic {
  --tile-light: #45464b;
  --tile: #26272c;
  --edge-light: #34353b;
  --edge: #24252b;
  --edge-dark: #0a0b0c;
  --trace: #34353b;
  --trace-dark: #65656e;
  --shadow: #000;
}
text {
  fill: var(--muted);
  font: 400 14px var(--vp-font-family-mono);
  paint-order: stroke fill;
  stroke: var(--surface);
  stroke-linejoin: round;
  stroke-width: 5px;
}
@media (max-width: 1120px) {
  text { font-size: 18px; }
}
@media (max-width: 860px) {
  text { font-size: 20px; }
}
.ck-solid-icon { fill: currentColor; }
.ck-outline-icon { stroke: currentColor; stroke-width: 1.9; fill: none; }
.ck-usb text { fill: #bc3f0c; }
.dark .ck-usb text { fill: #ff925c; }
.ck-wifi text { fill: var(--wifi); }
.ck-wifi, .ck-ios .ck-usb { opacity: 0; }
.ck-ios .ck-wifi { opacity: 1; }
.ck-signal { stroke-width: 4; stroke-dasharray: 16 84; stroke-dashoffset: -45; }
@media (prefers-reduced-motion: no-preference) {
  .ck-signal { animation: ck-travel 1.9s linear var(--offset) infinite; }
  .ck-ios { --phase: -5.25s; }
  .ck-usb { animation: ck-wired 8.4s var(--phase, 0s) infinite; }
  .ck-wifi { animation: ck-wireless 8.4s var(--phase, 0s) infinite; }
}
@keyframes ck-travel { to { stroke-dashoffset: -145; } }
@keyframes ck-wired {
  0%, 55%, 100% { opacity: 1; }
  58%, 97% { opacity: 0; }
}
@keyframes ck-wireless {
  0%, 55%, 100% { opacity: 0; }
  58%, 97% { opacity: 1; }
}
</style>
