<script setup lang="ts">
// Animated live-topology illustration for the landing hero.
// 10s loop: Android starts on USB, cable is "unplugged" at ~45%,
// traffic fails over to LAN, then USB is restored.
</script>

<template>
  <div class="tp-wrap" aria-hidden="true">
    <div class="tp-chrome">
      <span class="tp-dot" /><span class="tp-dot" /><span class="tp-dot" />
      <span class="tp-title">connekt-hub :: live topology</span>
      <span class="tp-live"><i />LIVE</span>
    </div>

    <svg class="tp-svg" viewBox="0 0 560 420" xmlns="http://www.w3.org/2000/svg">
      <defs>
        <pattern id="tp-dots" width="20" height="20" patternUnits="userSpaceOnUse">
          <circle cx="1" cy="1" r="1" class="tp-griddot" />
        </pattern>
        <radialGradient id="tp-glow" cx="50%" cy="50%" r="50%">
          <stop offset="0%" stop-color="#FF5A1F" stop-opacity="0.35" />
          <stop offset="100%" stop-color="#FF5A1F" stop-opacity="0" />
        </radialGradient>

        <path id="p-usb-a" d="M 150 92 C 210 92, 220 170, 222 180" />
        <path id="p-lan-a" d="M 96 120 C 96 210, 150 220, 214 214" />
        <path id="p-usb-i" d="M 150 328 C 210 328, 220 250, 222 240" />
        <path id="p-lan-w" d="M 410 92 C 350 92, 340 170, 338 180" />
        <path id="p-ctl" d="M 410 328 C 350 328, 340 250, 338 240" />
      </defs>

      <rect x="0" y="0" width="560" height="420" fill="url(#tp-dots)" />
      <circle cx="280" cy="210" r="150" fill="url(#tp-glow)" />

      <!-- links -->
      <g fill="none">
        <use href="#p-usb-a" class="tp-link tp-usb">
          <animate attributeName="opacity" values="1;1;0.15;0.15;1;1" keyTimes="0;0.44;0.48;0.92;0.96;1" dur="10s" repeatCount="indefinite" />
        </use>
        <use href="#p-lan-a" class="tp-link tp-lan">
          <animate attributeName="opacity" values="0.3;0.3;1;1;0.3;0.3" keyTimes="0;0.44;0.48;0.92;0.96;1" dur="10s" repeatCount="indefinite" />
        </use>
        <use href="#p-usb-i" class="tp-link tp-usb" />
        <use href="#p-lan-w" class="tp-link tp-lan" />
        <use href="#p-ctl" class="tp-link tp-ctl" />
      </g>

      <!-- unplug marker -->
      <g class="tp-cut" opacity="0">
        <animate attributeName="opacity" values="0;0;1;1;0;0" keyTimes="0;0.44;0.47;0.6;0.66;1" dur="10s" repeatCount="indefinite" />
        <circle cx="200" cy="116" r="9" />
        <path d="M 196 112 L 204 120 M 204 112 L 196 120" />
      </g>

      <!-- packets: Android over USB -->
      <g>
        <animate attributeName="opacity" values="1;1;0;0;1;1" keyTimes="0;0.44;0.46;0.94;0.96;1" dur="10s" repeatCount="indefinite" />
        <circle r="3.5" class="tp-pkt">
          <animateMotion dur="1.4s" repeatCount="indefinite"><mpath href="#p-usb-a" /></animateMotion>
        </circle>
        <circle r="3.5" class="tp-pkt">
          <animateMotion dur="1.4s" begin="0.7s" repeatCount="indefinite" keyPoints="1;0" keyTimes="0;1" calcMode="linear"><mpath href="#p-usb-a" /></animateMotion>
        </circle>
      </g>
      <!-- packets: Android over LAN (failover) -->
      <g opacity="0">
        <animate attributeName="opacity" values="0;0;1;1;0;0" keyTimes="0;0.47;0.5;0.92;0.94;1" dur="10s" repeatCount="indefinite" />
        <circle r="3.5" class="tp-pkt-lan">
          <animateMotion dur="1.6s" repeatCount="indefinite"><mpath href="#p-lan-a" /></animateMotion>
        </circle>
        <circle r="3.5" class="tp-pkt-lan">
          <animateMotion dur="1.6s" begin="0.8s" repeatCount="indefinite" keyPoints="1;0" keyTimes="0;1" calcMode="linear"><mpath href="#p-lan-a" /></animateMotion>
        </circle>
      </g>
      <!-- packets: iOS / Web / host -->
      <circle r="3.5" class="tp-pkt">
        <animateMotion dur="1.8s" repeatCount="indefinite" keyPoints="1;0" keyTimes="0;1" calcMode="linear"><mpath href="#p-usb-i" /></animateMotion>
      </circle>
      <circle r="3.5" class="tp-pkt">
        <animateMotion dur="1.8s" begin="0.9s" repeatCount="indefinite"><mpath href="#p-usb-i" /></animateMotion>
      </circle>
      <circle r="3.5" class="tp-pkt-lan">
        <animateMotion dur="2s" repeatCount="indefinite"><mpath href="#p-lan-w" /></animateMotion>
      </circle>
      <circle r="3.5" class="tp-pkt-ctl">
        <animateMotion dur="1.2s" repeatCount="indefinite" keyPoints="1;0" keyTimes="0;1" calcMode="linear"><mpath href="#p-ctl" /></animateMotion>
      </circle>
      <circle r="3.5" class="tp-pkt-ctl">
        <animateMotion dur="1.2s" begin="0.6s" repeatCount="indefinite"><mpath href="#p-ctl" /></animateMotion>
      </circle>

      <!-- link labels -->
      <text x="168" y="80" class="tp-lbl tp-lbl-usb">USB / adb reverse</text>
      <text x="22" y="236" class="tp-lbl tp-lbl-lan">LAN / ws</text>
      <text x="168" y="350" class="tp-lbl tp-lbl-usb">USB / usbmuxd</text>
      <text x="300" y="80" class="tp-lbl tp-lbl-lan">LAN / ws</text>
      <text x="268" y="350" class="tp-lbl tp-lbl-ctl">HTTP + WS control</text>

      <!-- hub -->
      <g class="tp-hub">
        <circle cx="280" cy="210" r="62" class="tp-ring">
          <animateTransform attributeName="transform" type="rotate" from="0 280 210" to="360 280 210" dur="24s" repeatCount="indefinite" />
        </circle>
        <circle cx="280" cy="210" r="74" class="tp-ring tp-ring-2">
          <animateTransform attributeName="transform" type="rotate" from="360 280 210" to="0 280 210" dur="36s" repeatCount="indefinite" />
        </circle>
        <rect x="214" y="178" width="132" height="64" rx="12" class="tp-hub-box" />
        <text x="280" y="204" class="tp-hub-name">connekt-hub</text>
        <text x="280" y="224" class="tp-hub-sub">merge / fan-out</text>
      </g>

      <!-- nodes -->
      <g class="tp-node">
        <rect x="30" y="68" width="120" height="50" rx="10" />
        <rect x="44" y="80" width="14" height="24" rx="3" class="tp-ico" />
        <text x="68" y="90" class="tp-n">Android</text>
        <text x="68" y="106" class="tp-s">dev1/appA</text>
        <g>
          <animate attributeName="opacity" values="1;1;0;0;1;1" keyTimes="0;0.44;0.46;0.94;0.96;1" dur="10s" repeatCount="indefinite" />
          <rect x="114" y="58" width="34" height="16" rx="4" class="tp-tag tp-tag-usb" />
          <text x="131" y="70" class="tp-tag-t">USB</text>
        </g>
        <g opacity="0">
          <animate attributeName="opacity" values="0;0;1;1;0;0" keyTimes="0;0.46;0.48;0.94;0.96;1" dur="10s" repeatCount="indefinite" />
          <rect x="114" y="58" width="34" height="16" rx="4" class="tp-tag tp-tag-lan" />
          <text x="131" y="70" class="tp-tag-t">LAN</text>
        </g>
      </g>

      <g class="tp-node">
        <rect x="30" y="304" width="120" height="50" rx="10" />
        <rect x="44" y="316" width="14" height="24" rx="4" class="tp-ico" />
        <text x="68" y="326" class="tp-n">iOS</text>
        <text x="68" y="342" class="tp-s">iphone/appB</text>
        <rect x="114" y="294" width="34" height="16" rx="4" class="tp-tag tp-tag-usb" />
        <text x="131" y="306" class="tp-tag-t">USB</text>
      </g>

      <g class="tp-node">
        <rect x="410" y="68" width="120" height="50" rx="10" />
        <rect x="422" y="82" width="22" height="18" rx="3" class="tp-ico" />
        <path d="M 422 87 L 444 87" class="tp-ico-line" />
        <text x="452" y="90" class="tp-n">Web / H5</text>
        <text x="452" y="106" class="tp-s">browser/tab1</text>
        <rect x="412" y="58" width="34" height="16" rx="4" class="tp-tag tp-tag-lan" />
        <text x="429" y="70" class="tp-tag-t">LAN</text>
      </g>

      <g class="tp-node">
        <rect x="410" y="304" width="120" height="50" rx="10" />
        <rect x="422" y="318" width="22" height="18" rx="3" class="tp-ico" />
        <text x="426" y="331" class="tp-ico-t">&gt;_</text>
        <text x="452" y="326" class="tp-n">Host tools</text>
        <text x="452" y="342" class="tp-s">py/node/rust</text>
      </g>
    </svg>

    <div class="tp-log">
      <div class="tp-log-line l1"><span class="tp-ts">+0.000</span> HELLO <b>dev1/appA</b> via <em class="u">usb</em></div>
      <div class="tp-log-line l2"><span class="tp-ts">+4.512</span> link <em class="u">usb</em> down &middot; standby <em class="l">lan</em> promoted</div>
      <div class="tp-log-line l3"><span class="tp-ts">+4.513</span> PEER_LIST dev1/appA active=<em class="l">lan</em> &middot; session kept</div>
    </div>
  </div>
</template>
