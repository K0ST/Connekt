<script setup lang="ts">
import { withBase } from 'vitepress'

defineProps<{ kind: 'parallel' | 'handoff' | 'app-to-app' | 'projects' }>()

const lanes = [
  { name: 'USB', color: 'var(--signal-color)', ink: 'var(--usb-ink)', labelY: 49,
    route: 'M138 95C161 95 156 62 183 62H305C331 62 326 95 348 95' },
  { name: 'Wi-Fi', color: 'var(--wifi)', ink: 'var(--wifi-ink)', labelY: 151,
    route: 'M138 95C161 95 156 128 183 128H305C331 128 326 95 348 95' },
]

const clients = [
  { name: 'Android', icon: 'si-android', x: 80, y: 76, width: 104 },
  { name: 'iOS', icon: 'si-apple', x: 400, y: 76, width: 84 },
  { name: 'Web', icon: 'lu-globe', x: 240, y: 152, width: 84 },
]

const projects = [
  { name: 'Hub A', x: 151, color: 'var(--signal-color)' },
  { name: 'Hub B', x: 329, color: 'var(--project-b)' },
]
const localApps = [
  { x: -56, y: 14, route: 'M-9 1H-26L-48 14H-56' },
  { x: 49, y: -22, route: 'M9 -3H21L40 -22H49' },
  { x: 49, y: 19, route: 'M9 4H23L40 19H49' },
]
</script>

<template>
  <svg class="ck-art" viewBox="0 0 480 190" fill="none" aria-hidden="true" focusable="false"
    stroke-linecap="round" stroke-linejoin="round">
    <template v-if="kind === 'parallel'">
      <path d="M120 95h18m210 0h20" stroke="var(--engraving)" stroke-width="2" />
      <g v-for="lane in lanes" :key="lane.name" :stroke="lane.color">
        <path :d="lane.route" opacity=".6" stroke-width="1.8" :stroke-dasharray="lane.name === 'Wi-Fi' ? '2 4' : undefined" />
        <path class="ck-lane-packets" :class="{ 'ck-radio-packets': lane.name === 'Wi-Fi' }"
          :d="lane.route" pathLength="100" />
        <text x="244" :y="lane.labelY" text-anchor="middle" :fill="lane.ink" stroke="none">{{ lane.name }}</text>
      </g>
      <g fill="var(--art-glow)" stroke="var(--engraving)" stroke-width="1.6">
        <circle cx="138" cy="95" r="3" /><circle cx="348" cy="95" r="3" />
      </g>

      <g class="ck-object">
        <path d="M56 48H105L117 64V144Q117 150 111 150H56Q50 150 50 144V54Q50 48 56 48Z"
          fill="var(--paper-under)" stroke="var(--paper-edge)" />
        <path d="M63 44h42l17 18v78q0 6-6 6H63q-6 0-6-6V50q0-6 6-6Z"
          fill="url(#ck-paper)" stroke="var(--paper-edge)" />
        <path d="M70 39h33l24 24v73q0 6-6 6H70q-6 0-6-6V45q0-6 6-6Z"
          fill="url(#ck-paper)" stroke="var(--paper-edge)" />
        <path d="M103 39v18q0 6 6 6h18" fill="var(--paper-under)" stroke="var(--paper-edge)" />
        <path d="M76 74h23m-23 6h15" stroke="var(--engraving)" stroke-width="2" opacity=".58" />
        <rect v-for="n in 9" :key="n" :x="76 + ((n - 1) % 3) * 14" :y="91 + Math.floor((n - 1) / 3) * 13"
          width="11" height="8" rx="1.6" :fill="n % 2 ? 'var(--signal-color)' : 'var(--wifi)'" />
      </g>

      <g class="ck-object">
        <path d="M361 57v9m0 6v13m67-18v19" stroke="#797d86" stroke-width="2.8" />
        <rect x="362" y="28" width="65" height="132" rx="12" fill="#131418" stroke="#626770" />
        <rect x="363" y="27" width="63" height="131" rx="11.5" fill="url(#ck-graphite)" stroke="#7d8187" />
        <rect x="367" y="32" width="55" height="121" rx="9" fill="url(#ck-glass)" stroke="#111216" />
        <rect x="384" y="35" width="21" height="3.5" rx="1.75" fill="#111216" />
        <path d="M379 56h19l13 13v57q0 3-3 3h-29q-3 0-3-3V59q0-3 3-3Z" fill="#353a42" stroke="#646b75" />
        <path d="M398 56v10q0 3 3 3h10" stroke="#747c87" />
        <g v-for="n in 9" :key="n">
          <rect class="ck-file-block" :x="380 + ((n - 1) % 3) * 10" :y="80 + Math.floor((n - 1) / 3) * 12"
            width="7.5" height="7.5" rx="1.3" :fill="n % 2 ? '#ff8556' : '#58cddd'"
            :style="{ '--block-delay': (n - 1) * .23 + 's' }" />
        </g>
        <path d="M386 148h17" stroke="#9298a3" stroke-width="2" />
      </g>
    </template>

    <template v-else-if="kind === 'handoff'">
      <defs>
        <clipPath id="ck-transfer-meter"><rect class="ck-meter-reveal" width="108" height="6" rx="2" /></clipPath>
      </defs>
      <g class="ck-air-link" stroke="var(--wifi)">
        <path d="M205 96h70" stroke-width="2" stroke-dasharray="1 6" />
        <g transform="translate(244 89)">
          <circle r="21" fill="var(--art-glow)" stroke="none" />
          <path d="M-15-3q15-14 30 0m-25 6q10-9 20 0m-14 5q4-4 8 0" stroke-width="3.3" />
          <circle cy="13" r="1.7" fill="var(--wifi)" stroke="none" />
        </g>
      </g>
      <g class="ck-moving-plug">
        <g class="ck-object">
          <rect x="-110" y="89" width="243" height="14" fill="url(#ck-alloy)" stroke="#a6aab1" stroke-width=".7" />
          <rect x="88" y="84" width="42" height="24" rx="5" fill="url(#ck-alloy)" stroke="#a4a9b1" />
          <rect x="180" y="82" width="35" height="28" rx="5" fill="url(#ck-alloy)" stroke="#969da8" />
          <path d="M197 85v3m0 16v3m13-21v20" stroke="#8a9099" stroke-width="1.6" />
          <rect x="110" y="73" width="77" height="46" rx="8" fill="url(#ck-alloy)" stroke="#9ba0a9" />
          <path d="M180 75v42" stroke="#b1b5bb" />
          <g stroke="#777d86" stroke-width="1.6">
            <path d="M133 96h27m-22 0 6-6h8m-9 6 6 6h5" />
            <circle cx="133" cy="96" r="2.4" fill="#777d86" />
            <circle cx="152" cy="90" r="1.5" fill="#777d86" />
            <path d="m158 93 5 3-5 3zM153 100h3v3h-3z" fill="#777d86" />
          </g>
        </g>
      </g>
      <g class="ck-object">
        <rect x="276" y="55" width="159" height="85" rx="13" fill="#181a1e" stroke="#686e78" />
        <rect x="276" y="52" width="159" height="85" rx="13" fill="url(#ck-graphite)" stroke="#787c84" />
        <rect x="282" y="57" width="147" height="74" rx="9" fill="url(#ck-glass)" stroke="#15161a" />
        <path d="M277 85v21" stroke="#15171b" stroke-width="2.5" />
        <path d="M287 85v18" stroke="#0a0c0f" stroke-width="3.5" />
        <path d="M304 74h10l7 7v15h-17q-2 0-2-2V76q0-2 2-2Z" fill="#343940" stroke="#a6adb7" />
        <path d="M314 74v7h7" stroke="#a6adb7" />
        <text x="330" y="90" fill="#e2e5ea">clip.mov</text>
        <g transform="translate(302 108)">
          <rect width="108" height="6" rx="3" fill="#4b5059" />
          <g clip-path="url(#ck-transfer-meter)">
            <rect width="39" height="6" rx="2" fill="#ff8050" />
            <rect x="40" width="43" height="6" rx="1" fill="#58cddd" />
            <rect x="84" width="24" height="6" rx="2" fill="#ff8050" />
          </g>
        </g>
      </g>
    </template>

    <g v-else-if="kind === 'app-to-app'" class="ck-delivery">
      <defs>
        <g id="ck-file-copy">
          <path d="M-6-9h8l6 6V8q0 2-2 2H-6q-2 0-2-2V-7q0-2 2-2Z" fill="var(--caption)" stroke="var(--usb-ink)" stroke-width="1.6" />
          <path d="M2-9v6h6M-4 2h7m-7 3h4" stroke="var(--usb-ink)" />
        </g>
      </defs>
      <path d="M80 76H400M240 76v76" stroke="var(--engraving)" stroke-opacity=".55" stroke-width="1.6" />
      <g class="ck-chat-phase" stroke="var(--signal-color)">
        <path d="M80 76H400" stroke-width="1.8" opacity=".7" />
        <path d="m177 72 5 4-5 4m133-8 5 4-5 4" stroke-width="2.2" />
      </g>
      <g transform="translate(240 76)">
        <use v-for="app in clients" :key="app.name" href="#ck-file-copy" class="ck-file-copy"
          :class="{ 'ck-web-copy': app.name === 'Web' }"
          :style="{ '--dx': (app.x - 240) + 'px', '--dy': (app.y - 76) + 'px' }" />
      </g>
      <g v-for="app in clients" :key="app.name" :transform="'translate(' + app.x + ' ' + app.y + ')'">
        <g class="ck-slip" :transform="'translate(' + (-app.width / 2) + ' 0)'">
          <rect y="-16" :width="app.width" height="38" rx="8" fill="var(--paper-under)" stroke="var(--paper-edge)" />
          <rect y="-19" :width="app.width" height="38" rx="8" fill="url(#ck-paper)" stroke="var(--paper-edge)" />
          <use :href="'#' + app.icon" x="11" y="-10" width="21" height="21"
            :fill="app.name === 'Web' ? 'none' : 'currentColor'" :stroke="app.name === 'Web' ? 'currentColor' : 'none'" stroke-width="1.7" />
          <text x="39" y="5" fill="currentColor">{{ app.name }}</text>
        </g>
        <g class="ck-file-receipt" :class="{ 'ck-web-receipt': app.name === 'Web' }"
          :transform="'translate(' + (app.width / 2 - 4) + ' -17)'">
          <circle r="9" fill="var(--caption)" stroke="var(--verified)" />
          <path d="m-4 0 2.7 2.8 5.6-5.7" stroke="var(--verified)" stroke-width="2" />
        </g>
      </g>
      <g class="ck-object">
        <rect x="209" y="46" width="62" height="63" rx="13" fill="#15171b" stroke="#626773" />
        <rect x="209" y="42" width="62" height="63" rx="13" fill="url(#ck-graphite)" stroke="#727883" />
        <image :href="withBase('/logo-mark-dark.svg')" x="226" y="49" width="28" height="28" />
        <text x="240" y="95" text-anchor="middle" fill="#f5f5f7">Hub</text>
      </g>
      <g class="ck-chat-phase">
        <g class="ck-chat-bubble">
          <path d="M-10-23h20a5 5 0 0 1 5 5v9a5 5 0 0 1-5 5H1l-6 5v-5h-5a5 5 0 0 1-5-5v-9a5 5 0 0 1 5-5Z"
            fill="#ff915f" stroke="#ad431b" />
          <text y="-9" text-anchor="middle" fill="#321c13">Hi</text>
        </g>
      </g>
    </g>

    <template v-else>
      <g class="ck-object">
        <path d="M225 147h30l3 18 24 4q3 1 3 4h-90q0-3 3-4l24-4Z" fill="url(#ck-alloy)" stroke="#999fa9" />
        <rect x="54" y="18" width="372" height="138" rx="10" fill="url(#ck-graphite)" stroke="#727781" />
        <rect x="61" y="25" width="358" height="123" rx="5" fill="url(#ck-paper)" stroke="#1a1c20" />
        <circle cx="240" cy="21.5" r="1.3" fill="#9298a2" />
        <path d="M240 38v97" stroke="var(--paper-edge)" stroke-dasharray="2 4" />
      </g>
      <g v-for="(project, i) in projects" :key="project.name" :transform="'translate(' + project.x + ' 80)'"
        :color="project.color" :style="{ '--local-delay': i ? '-2.3s' : '-1.2s' }">
        <g v-for="app in localApps" :key="app.y">
          <path :d="app.route" stroke="currentColor" stroke-width="1.5" opacity=".5" />
          <path class="ck-local-packet" :d="app.route" pathLength="100" stroke="currentColor" />
          <g :transform="'translate(' + app.x + ' ' + app.y + ')'">
            <rect x="-7" y="-7" width="14" height="14" rx="3" fill="url(#ck-paper)" stroke="currentColor" />
            <rect x="-3" y="-3" width="6" height="6" rx="1.2" fill="currentColor" opacity=".8" />
          </g>
        </g>
        <ellipse cy="23" rx="24" ry="7" fill="currentColor" opacity=".13" />
        <path d="M-21-10 0-22l21 12v25L0 27l-21-12Z" fill="currentColor" />
        <path d="M0 2l21-12v25L0 27Z" fill="#14181f" opacity=".26" />
        <path d="M-21-10 0-22l21 12L0 2Z" fill="white" fill-opacity=".25" stroke="white" stroke-opacity=".6" />
        <path d="M0 2v24" stroke="white" stroke-opacity=".34" />
        <text y="53" text-anchor="middle" fill="var(--muted)">{{ project.name }}</text>
      </g>
    </template>
  </svg>
</template>

<style scoped>
.ck-art {
  display: block;
  width: 100%;
  height: auto;
  background:
    radial-gradient(circle, var(--art-dot) .8px, transparent 1px) center / 15px 15px,
    radial-gradient(ellipse at 50% 40%, var(--art-glow), var(--art-bg) 84%);
}
text { font: 400 13px var(--vp-font-family-mono); }
.ck-object { filter: drop-shadow(0 4px 3px rgb(0 0 0 / 15%)); }
.ck-slip { filter: drop-shadow(0 2px 2px rgb(0 0 0 / 9%)); }
.ck-lane-packets { stroke-width: 5.5; stroke-dasharray: 6 44; stroke-dashoffset: -4; }
.ck-radio-packets { stroke-dashoffset: -27; }
.ck-meter-reveal { transform: scaleX(.72); }
.ck-local-packet { stroke-width: 4; stroke-dasharray: 6 104; stroke-dashoffset: -48; }
.ck-delivery { --delivery-cycle: 8s; }
.ck-chat-bubble { transform: translate(163px, 76px); }
.ck-file-copy, .ck-file-receipt { opacity: 0; }
/* The still illustration shows the chat across the top and a saved file on the Web branch. */
.ck-web-copy { opacity: 1; transform: translateY(44px); }
.ck-web-receipt { opacity: 1; }
@media (prefers-reduced-motion: no-preference) {
  .ck-lane-packets { animation: ck-lane-flow 1.9s linear infinite; }
  .ck-radio-packets { animation-delay: -.85s; }
  .ck-file-block { animation: ck-block-arrives 4.8s linear calc(var(--block-delay) - 2.15s) infinite; }
  .ck-moving-plug { animation: ck-unplug 8s ease-in-out infinite; }
  .ck-air-link { animation: ck-air-link 8s ease-in-out infinite; }
  .ck-meter-reveal { animation: ck-transfer-progress 8s linear infinite; }
  .ck-chat-phase { animation: ck-chat-phase var(--delivery-cycle) linear infinite; }
  .ck-chat-bubble { animation: ck-forward-message var(--delivery-cycle) linear infinite; }
  .ck-file-copy { animation: ck-send-copies var(--delivery-cycle) ease-in-out infinite; }
  .ck-file-receipt { animation: ck-saved-copy var(--delivery-cycle) linear infinite; }
  .ck-local-packet { animation: ck-deliver 3.6s linear var(--local-delay) infinite; }
}
@keyframes ck-lane-flow { from { stroke-dashoffset: 0; } to { stroke-dashoffset: -50; } }
@keyframes ck-block-arrives { 0%, 14%, 100% { opacity: .17; } 20%, 84% { opacity: 1; } }
@keyframes ck-unplug {
  0%, 20%, 85%, 100% { transform: translateX(89px); }
  34%, 71% { transform: translateX(0); }
}
@keyframes ck-air-link { 0%, 23%, 83%, 100% { opacity: 0; } 34%, 72% { opacity: 1; } }
@keyframes ck-transfer-progress {
  0% { transform: scaleX(.1); }
  28% { transform: scaleX(.36); }
  77% { transform: scaleX(.78); }
  95%, 100% { transform: scaleX(1); }
}
@keyframes ck-deliver {
  0%, 10% { stroke-dashoffset: 7; opacity: 0; }
  12% { stroke-dashoffset: 6; opacity: 1; }
  51% { stroke-dashoffset: -98; opacity: 1; }
  54%, 100% { stroke-dashoffset: -100; opacity: 0; }
}
@keyframes ck-chat-phase { 0%, 55% { opacity: 1; } 59%, 100% { opacity: 0; } }
@keyframes ck-forward-message {
  0%, 7% { transform: translate(100px, 56px); }
  13% { transform: translate(139px, 76px); }
  22% { transform: translate(202px, 76px); }
  28%, 33% { transform: translate(240px, 41px); }
  39% { transform: translate(278px, 76px); }
  48% { transform: translate(348px, 76px); }
  54%, 100% { transform: translate(388px, 56px); }
}
@keyframes ck-send-copies {
  0%, 59% { opacity: 0; transform: translate(0); }
  60% { opacity: 1; transform: translate(0); }
  80% { opacity: 1; transform: translate(var(--dx), var(--dy)); }
  81%, 100% { opacity: 0; transform: translate(var(--dx), var(--dy)); }
}
@keyframes ck-saved-copy { 0%, 77%, 100% { opacity: 0; } 81%, 96% { opacity: 1; } }
</style>
