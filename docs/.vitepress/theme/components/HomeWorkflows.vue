<script setup lang="ts">
import { withBase } from 'vitepress'
import HomeFeatureArt from './HomeFeatureArt.vue'

const features = [
  {
    art: 'parallel',
    title: 'Two links, one transfer',
    description: 'USB and Wi-Fi carry different parts of the same large file.',
    href: '/file-transfer#multipath-and-resume',
  },
  {
    art: 'handoff',
    title: 'Unplug and keep going',
    description: 'Pair by cable or code. Either link can take over mid-transfer.',
    href: '/guide/architecture#multipath-and-failover',
  },
  {
    art: 'app-to-app',
    title: 'Any app can send',
    description: 'Message another app through the Hub. Get a receipt for each file saved.',
    href: '/api#delivery-rules-pc-phone-a-phone-b-connected',
  },
  {
    art: 'projects',
    title: 'A Hub for each project',
    description: 'Run several Hubs on one computer. Each sees only its own apps.',
    href: '/control-api#separate-products',
  },
] as const
</script>

<template>
  <section id="features" class="ck-workflows" aria-labelledby="ck-workflow-title">
    <div class="ck-wrap">
      <div class="ck-section-head">
        <h2 id="ck-workflow-title">What sets Connekt apart<span>.</span></h2>
        <a class="ck-link" :href="withBase('/guide/demos')">
          <svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="10" /><path d="m10 8 6 4-6 4z" /></svg>
          Watch demos
        </a>
      </div>

      <svg class="ck-sprite" aria-hidden="true" focusable="false">
        <defs>
          <linearGradient id="ck-paper" x2=".18" y2="1">
            <stop stop-color="var(--paper-top)" /><stop offset="1" stop-color="var(--paper-bottom)" />
          </linearGradient>
          <linearGradient id="ck-graphite" x2=".25" y2="1">
            <stop stop-color="#545860" /><stop offset=".42" stop-color="#36393f" /><stop offset="1" stop-color="#1a1c21" />
          </linearGradient>
          <linearGradient id="ck-glass" x2=".6" y2="1">
            <stop stop-color="#353940" /><stop offset=".5" stop-color="#202327" /><stop offset="1" stop-color="#16181b" />
          </linearGradient>
          <linearGradient id="ck-alloy" x2="0" y2="1">
            <stop stop-color="#989da5" /><stop offset=".1" stop-color="#e5e7e9" />
            <stop offset=".32" stop-color="#fafafa" /><stop offset=".78" stop-color="#d6d8dc" />
            <stop offset=".95" stop-color="#b3b6bd" /><stop offset="1" stop-color="#878b93" />
          </linearGradient>
        </defs>
      </svg>

      <div class="ck-figures">
        <a v-for="feature in features" :id="'feature-' + feature.art" :key="feature.art" class="ck-feature" :href="withBase(feature.href)">
          <HomeFeatureArt :kind="feature.art" />
          <div class="ck-caption">
            <h3>{{ feature.title }}</h3>
            <svg viewBox="0 0 24 24" aria-hidden="true"><use href="#lu-arrow-right" /></svg>
            <p>{{ feature.description }}</p>
          </div>
        </a>
      </div>
    </div>
  </section>
</template>

<style scoped>
.ck-workflows {
  --art-bg: #f0f1f3;
  --art-glow: #fafbfc;
  --art-dot: #9ba2b147;
  --paper-top: #fff;
  --paper-bottom: #eef0f3;
  --paper-edge: #adb3bd;
  --paper-under: #d6d9df;
  --engraving: #68717e;
  --usb-ink: #ac3c15;
  --wifi-ink: #096a7c;
  --verified: #217255;
  --project-b: #687896;
  --caption: #fff;
  scroll-margin-top: var(--vp-nav-height);
}
.dark .ck-workflows {
  --art-bg: #15171b;
  --art-glow: #23262c;
  --art-dot: #8f9aaf3d;
  --paper-top: #41454c;
  --paper-bottom: #2d3036;
  --paper-edge: #626874;
  --paper-under: #25272c;
  --engraving: #a0a7b4;
  --usb-ink: #ff9c76;
  --wifi-ink: #68d9e6;
  --verified: #76dbac;
  --project-b: #adbcd8;
  --caption: #111216;
}
.ck-section-head h2 span { color: var(--signal-color); }
.ck-figures {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: clamp(16px, 1.7vw, 24px);
}
.ck-feature {
  scroll-margin-top: calc(var(--vp-nav-height) + 12px);
  display: flex;
  flex-direction: column;
  overflow: hidden;
  border: 1px solid var(--line);
  border-radius: 14px;
  background: var(--caption);
}
.ck-feature:is(:hover, :focus-visible) { border-color: var(--engraving); }
.ck-caption {
  display: grid;
  grid-template-columns: 1fr auto;
  align-items: center;
  gap: 6px 14px;
  border-top: 1px solid var(--line);
  padding: clamp(16px, 1.6vw, 23px) clamp(18px, 2vw, 28px);
}
.ck-caption h3 { font-size: clamp(21px, 1.9vw, 27px); line-height: 1.14; letter-spacing: -.045em; }
.ck-caption p { grid-column: 1 / -1; color: var(--muted); font-size: 15px; line-height: 1.5; text-wrap: pretty; }
.ck-caption svg { width: 18px; height: 18px; fill: none; stroke: var(--muted); stroke-width: 1.6; stroke-linecap: round; stroke-linejoin: round; }
.ck-feature:is(:hover, :focus-visible) .ck-caption svg { stroke: var(--signal-color); }
@media (max-width: 640px) {
  .ck-figures { grid-template-columns: minmax(0, 1fr); }
  .ck-caption p { font-size: 14px; }
}
</style>
