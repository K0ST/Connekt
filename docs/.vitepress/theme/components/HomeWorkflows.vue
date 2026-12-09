<script setup lang="ts">
import { withBase } from 'vitepress'

const receivers = [
  { x: 86, symbol: 'si-android', route: 'M188 138V130Q188 111 170 111H105Q86 111 86 92V82' },
  { x: 188, symbol: 'si-apple', route: 'M188 138V82' },
  { x: 290, symbol: 'lu-globe', route: 'M188 138V130Q188 111 206 111H271Q290 111 290 92V82' },
]

const projects = [
  { x: 112, y: 78, color: 'var(--signal-color)' },
  { x: 265, y: 141, color: 'var(--cube)' },
]
</script>

<template>
  <section class="ck-workflows" aria-labelledby="ck-workflow-title">
    <div class="ck-wrap">
      <div class="ck-section-head">
        <h2 id="ck-workflow-title">Built for real devices.</h2>
        <a class="ck-link" :href="withBase('/guide/demos')">
          <svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="10" /><path d="m10 8 6 4-6 4z" /></svg>
          Watch demos
        </a>
      </div>
      <div class="ck-figures">
        <a :href="withBase('/guide/architecture#multipath-and-failover')" class="ck-feature">
          <svg class="ck-art" viewBox="0 0 376 210" fill="none" aria-hidden="true">
            <defs>
              <linearGradient id="ck-alloy" x2="0" y2="1">
                <stop stop-color="#a6a6a9" /><stop offset=".1" stop-color="#ebebeb" />
                <stop offset=".32" stop-color="#fefefe" /><stop offset=".79" stop-color="#d6d6d8" />
                <stop offset=".95" stop-color="#b4b4b7" /><stop offset="1" stop-color="#858589" />
              </linearGradient>
              <linearGradient id="ck-rubber" x2="0" y2="1">
                <stop stop-color="#15151a" /><stop offset=".12" stop-color="#48494e" />
                <stop offset=".35" stop-color="#37383c" /><stop offset=".92" stop-color="#101113" />
                <stop offset="1" stop-color="#292a2e" />
              </linearGradient>
              <linearGradient id="ck-connector" x2="0" y2="1">
                <stop stop-color="#aeafb4" /><stop offset=".09" stop-color="#e2e2e6" />
                <stop offset=".15" stop-color="#aaa9af" /><stop offset=".75" stop-color="#c7c7ca" />
                <stop offset=".95" stop-color="#e3e4e5" /><stop offset="1" stop-color="#717176" />
              </linearGradient>
            </defs>
            <g stroke="currentColor" opacity=".18">
              <circle cx="188" cy="105" r="81" stroke-dasharray="2 5" />
              <circle cx="188" cy="105" r="61" />
              <path d="M188 12v12m0 162v12M176 105h24" />
            </g>
            <path d="M88 105H280" stroke="var(--wifi)" stroke-width="1.8" stroke-dasharray="3 5" />
            <g class="ck-plug">
              <path fill="url(#ck-alloy)" d="M-90 98H38v14H-90z" />
              <path fill="url(#ck-alloy)" stroke="#a9a9ad" stroke-width=".5" d="M12 93h35v24H12q-5 0-5-5V98q0-5 5-5Z" />
              <rect x="101" y="88" width="34" height="34" rx="3" fill="url(#ck-connector)" stroke="#8a8c90" stroke-width=".6" />
              <rect x="118" y="95" width="6" height="2.6" rx="1" fill="#787a80" />
              <rect x="118" y="112.4" width="6" height="2.6" rx="1" fill="#787a80" />
              <rect x="31" y="79" width="77" height="52" rx="8" fill="url(#ck-alloy)" stroke="#aaabb1" stroke-width=".7" />
              <path d="M99 80v50" stroke="#777a84" opacity=".35" />
              <path d="M100 80v50" stroke="white" opacity=".7" />
              <g stroke="#87888e" stroke-width="1.4" stroke-linejoin="round" stroke-linecap="round">
                <path d="M51 105h27m-23 0 6-6h8m-7 6 6 6h5" />
                <circle cx="51" cy="105" r="2.7" fill="#87888e" />
                <circle cx="70" cy="99" r="1.6" fill="#87888e" />
                <path fill="#87888e" d="m78 103 4 2-4 2zM73 109h3v3h-3z" />
              </g>
            </g>
            <g class="ck-socket">
              <path fill="url(#ck-rubber)" d="M308 98H480v14H308z" />
              <rect x="320" y="91" width="44" height="28" rx="5" fill="url(#ck-rubber)" />
              <rect x="249" y="75" width="92" height="60" rx="9" fill="url(#ck-rubber)" stroke="#18191c" />
              <path d="M258 76v58M262 76v58" stroke="#77777a" stroke-width=".8" />
              <rect x="246" y="83" width="6" height="44" rx="3" fill="url(#ck-connector)" />
              <rect x="289" y="101" width="18" height="7" rx="3.5" fill="#0f1011" stroke="#4e4f53" />
              <rect x="292" y="103" width="12" height="3" rx="1.5" fill="#ff6c1c" />
              <path v-for="n in 4" :key="n" :d="'M' + (314 + n*4) + ' 80v50'" stroke="black" opacity=".35" stroke-width="2" />
            </g>
            <g class="ck-wireless" stroke="var(--wifi)" stroke-width="5.2" stroke-linecap="round">
              <circle cx="188" cy="105" r="38" stroke="none" fill="var(--art-bg)" />
              <path class="ck-wave" d="M177 113q11-10 22 0" />
              <path class="ck-wave" d="M169 105q19-17 38 0" style="animation-delay: .17s" />
              <path class="ck-wave" d="M161 97q27-24 54 0" style="animation-delay: .34s" />
              <circle cx="188" cy="121" r="1.8" fill="var(--wifi)" />
            </g>
          </svg>
          <h3>USB + Wi-Fi multipath</h3>
          <p>Pair over USB or a wireless code, aggregate USB and Wi-Fi links with auto-resume, and connect Android over AOA without USB debugging.</p>
        </a>

        <a :href="withBase('/file-transfer')" class="ck-feature">
          <svg class="ck-art" viewBox="0 0 376 210" fill="none" aria-hidden="true">
            <defs>
              <linearGradient id="ck-button" x2=".2" y2="1">
                <stop stop-color="#54555a" /><stop offset="1" stop-color="#191a1c" />
              </linearGradient>
              <linearGradient id="ck-app" x2=".1" y2="1">
                <stop stop-color="var(--window)" /><stop offset="1" stop-color="var(--window-edge)" />
              </linearGradient>
              <g id="ck-received">
                <circle r="11" fill="var(--signal-color)" stroke="var(--art-bg)" stroke-width="2" />
                <path d="m-4 0 3 3 5-6" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" />
              </g>
            </defs>
            <g stroke="currentColor" opacity=".13" stroke-dasharray="3 5">
              <path d="M24 50h328M86 12v175M290 12v175M188 12v175" />
            </g>
            <g stroke="var(--signal-color)" stroke-linecap="round">
              <path v-for="app in receivers" :key="app.symbol" :d="app.route" stroke-width="1.8" opacity=".55" />
              <path class="ck-packet ck-single" :d="receivers[1].route" pathLength="100" />
              <path v-for="app in receivers" :key="app.x" class="ck-packet" :d="app.route" pathLength="100" />
            </g>
            <g v-for="({ x, symbol }, i) in receivers" :key="symbol" :transform="'translate(' + x + ' 51)'">
              <g class="ck-window">
                <rect x="-33" y="-24" width="66" height="56" rx="10" fill="var(--window-shadow)" stroke="var(--window-line)" />
                <rect x="-33" y="-27" width="66" height="55" rx="10" fill="url(#ck-app)" stroke="var(--window-line)" />
                <path d="M-32-14H32" stroke="var(--window-line)" />
                <circle v-for="n in 3" :key="n" :cx="-30 + n * 7" cy="-20" r="1.7" fill="currentColor" opacity=".35" />
                <use :href="'#' + symbol" x="-12" y="-5" width="24" height="24"
                  :fill="i === 2 ? 'none' : 'currentColor'" :stroke="i === 2 ? 'currentColor' : 'none'" stroke-width="1.8" />
              </g>
              <circle cy="31" r="3" fill="var(--signal-color)" />
              <g transform="translate(30 -22)">
                <use v-if="i === 1" href="#ck-received" class="ck-received ck-single" />
                <use href="#ck-received" class="ck-received" />
              </g>
            </g>
            <circle cx="188" cy="111" r="3.2" fill="var(--signal-color)" />
            <g class="ck-sender">
              <rect x="160" y="139" width="56" height="53" rx="14" fill="#0d0e10" />
              <rect x="160" y="135" width="56" height="53" rx="14" stroke="#59595f" fill="url(#ck-button)" />
              <path d="m176 161 24-11-8 24-6-10Z" fill="#ff723b" stroke="#ff8f5b" stroke-width="1.6" stroke-linejoin="round" />
              <path d="m186 164 13-13" stroke="#2b2b2e" stroke-width="1.5" />
            </g>
          </svg>
          <h3>Verified delivery to any app</h3>
          <p>Deliver messages, live streams, and verified atomic file transfers with SHA-256 receipts to one app, a group, or everyone at once.</p>
        </a>

        <a :href="withBase('/control-api#separate-products')" class="ck-feature">
          <svg class="ck-art" viewBox="0 0 376 210" fill="none" aria-hidden="true">
            <defs>
              <linearGradient id="ck-orange" x2="0" y2="1">
                <stop stop-color="#ff925e" /><stop offset="1" stop-color="#ff5717" />
              </linearGradient>
              <g id="ck-space">
                <path d="M-29-9v26L0 34l29-17V-9" fill="currentColor" opacity=".16" />
                <path d="M-29-23v32L0 26l29-17V-23Z" fill="currentColor" />
                <path d="M0-6v32L29 9v-32Z" fill="#07080d" opacity=".24" />
                <path d="M-29-23 0-40 29-23 0-6Z" fill="currentColor" />
                <path d="M-29-23 0-40 29-23 0-6Z" fill="white" opacity=".25" stroke="white" stroke-width="1.2" />
                <path d="M0-6v32" stroke="white" opacity=".35" />
              </g>
            </defs>
            <path d="M98 201 278 9" stroke="currentColor" opacity=".26" stroke-dasharray="4 5" />
            <g v-for="(project, i) in projects" :key="project.x" :color="project.color"
              :transform="'translate(' + project.x + ' ' + project.y + ')'" :style="{ '--phase': i ? '-1.8s' : '0s' }">
              <ellipse rx="96" ry="48" stroke="currentColor" stroke-dasharray="3 4" opacity=".45" />
              <ellipse rx="73" ry="36" stroke="currentColor" opacity=".7" />
              <ellipse rx="52" ry="26" fill="currentColor" fill-opacity=".06" stroke="currentColor" opacity=".5" />
              <ellipse class="ck-ripple" rx="73" ry="36" stroke="currentColor" stroke-width="2" />
              <g stroke="currentColor" stroke-linecap="round">
                <path v-for="d in ['M-22 0H-73', 'M18 -5L63 -18', 'M13 15L28 33']" :key="d"
                  :d="d" class="ck-local-signal" pathLength="100" />
              </g>
              <g class="ck-satellites" fill="currentColor" stroke="var(--art-bg)" stroke-width="2">
                <circle cx="-73" r="5.5" /><circle cx="63" cy="-18" r="5.5" /><circle cx="28" cy="33.25" r="5.5" />
              </g>
              <use href="#ck-space" />
              <path v-if="i === 0" d="M-29-23 0-40 29-23 0-6Z" fill="url(#ck-orange)" stroke="#ffae89" stroke-width=".8" />
            </g>
          </svg>
          <h3>Keep projects separate</h3>
          <p>Run multiple Hubs on one computer with isolated app IDs, encrypted wireless pairing, and zero cross-talk between projects.</p>
        </a>
      </div>
    </div>
  </section>
</template>

<style scoped>
.ck-figures {
  --art-bg: #f1f2f4;
  --window: #fff;
  --window-edge: #f1f1f3;
  --window-line: #c2c3cb;
  --window-shadow: #dcdee3;
  --cube: #3a3c44;
  display: grid;
  grid-template-columns: repeat(3, 1fr);
  gap: clamp(18px, 2.2vw, 32px);
}
.dark .ck-figures {
  --art-bg: #15161a;
  --window: #3b3c42;
  --window-edge: #27282d;
  --window-line: #55565e;
  --window-shadow: #17181c;
  --cube: #a5a7b4;
}
.ck-art {
  display: block;
  width: 100%;
  border: 1px solid var(--line);
  border-radius: 12px;
  background-color: var(--art-bg);
  background-image: radial-gradient(circle, color-mix(in srgb, currentColor 10%, transparent) .8px, transparent 1px);
  background-size: 15px 15px;
  background-position: center;
}
.ck-feature h3 { margin: 23px 0 8px; font-size: clamp(20px, 2vw, 26px); letter-spacing: -.05em; line-height: 1.18; }
.ck-feature p { font-size: 15px; color: var(--muted); line-height: 1.6; max-width: 36ch; }
.ck-plug, .ck-socket, .ck-window, .ck-sender { filter: drop-shadow(0 5px 4px rgb(0 0 0 / 12%)); }
.ck-packet, .ck-received, .ck-ripple, .ck-local-signal { opacity: 0; }
.ck-wireless { transform-origin: 188px 105px; }
.ck-packet, .ck-local-signal { stroke-width: 6; stroke-dasharray: .1 105; }
.ck-feature:is(:hover, :focus-visible) .ck-art { border-color: var(--muted); }

@media (prefers-reduced-motion: no-preference) {
  .ck-plug { animation: ck-connect 7s ease-in-out infinite; --travel: 72px; }
  .ck-socket { animation: ck-connect 7s ease-in-out infinite; --travel: -66px; }
  .ck-wireless { animation: ck-backup 7s ease-in-out infinite; }
  .ck-wave { animation: ck-wave 1.75s ease-in-out infinite; }

  /* The first message goes to one app, the second goes to all three. */
  .ck-packet { animation: ck-send 6s linear infinite; }
  .ck-received { animation: ck-receive 6s ease-out infinite; }
  .ck-single { animation-delay: -3s; }
  .ck-sender { animation: ck-tap 3s ease-in-out infinite; }

  .ck-local-signal { animation: ck-local 3.6s linear var(--phase) infinite; }
  .ck-ripple { animation: ck-ripple 3.6s ease-out var(--phase) infinite; }
  .ck-satellites { animation: ck-arrive 3.6s var(--phase) infinite; }
}

@keyframes ck-connect {
  0%, 14%, 54%, 100% { transform: translateX(0); }
  26%, 42% { transform: translateX(var(--travel)); }
}
@keyframes ck-backup {
  0%, 14%, 54%, 100% { opacity: 1; transform: scale(1); }
  20%, 48% { opacity: 0; transform: scale(.55); }
}
@keyframes ck-wave { 0%, 65%, 100% { opacity: 1; } 35% { opacity: .32; } }
@keyframes ck-tap { 0%, 12%, 100% { transform: none; } 6% { transform: translateY(3px); } }
@keyframes ck-send {
  0%, 53% { opacity: 0; stroke-dashoffset: 0; }
  54% { opacity: 1; stroke-dashoffset: 0; }
  70% { opacity: 1; stroke-dashoffset: -100; }
  71%, 100% { opacity: 0; stroke-dashoffset: -100; }
}
@keyframes ck-receive {
  0%, 69%, 96%, 100% { opacity: 0; transform: scale(.5); }
  73%, 90% { opacity: 1; transform: scale(1); }
}
@keyframes ck-local {
  0%, 5% { opacity: 0; stroke-dashoffset: 0; }
  12% { opacity: 1; }
  35% { opacity: 1; stroke-dashoffset: -100; }
  36%, 100% { opacity: 0; stroke-dashoffset: -100; }
}
@keyframes ck-ripple {
  0%, 5% { opacity: 0; transform: scale(.45); }
  18% { opacity: .5; }
  55%, 100% { opacity: 0; transform: scale(1.32); }
}
@keyframes ck-arrive { 32%, 52% { stroke-width: 2; } 38% { stroke-width: 5; stroke: currentColor; } }
@media (max-width: 760px) {
  .ck-figures { grid-template-columns: 1fr; gap: 34px; }
  .ck-feature h3 { margin-top: 18px; font-size: 24px; }
  .ck-feature p { max-width: none; }
}
</style>
