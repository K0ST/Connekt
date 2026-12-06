<script setup lang="ts">
import { withBase } from 'vitepress'
import { LANG_ITEMS } from './homeData'
</script>

<template>
  <section id="get-started" class="ck-start" aria-labelledby="ck-start-title">
    <div class="ck-start-content">
      <h2 id="ck-start-title">Connect your first device<span>.</span></h2>
      <div class="ck-actions">
        <svg v-for="side in ['left', 'right']" :key="side" :class="['ck-traces', side]"
          viewBox="0 0 480 300" preserveAspectRatio="xMaxYMid slice" fill="none" aria-hidden="true">
          <g stroke="currentColor" stroke-width="1.3" stroke-linejoin="round">
            <path d="M0 29H98L164 95H237L272 130H375M0 39H94L160 105H233L268 140H341" />
            <path d="M0 88H73L117 132H171M0 99H69L112 142H142" />
            <path d="M0 150H417M0 160H90L106 176H233L249 160H323" />
            <path d="M0 262H88L165 185H275L290 170H369M0 277H88L170 195H281L296 180H346" />
            <path d="M0 241H93L124 210H137M0 215H70L96 189" />
            <circle v-for="[x,y] in [[375,130],[341,140],[171,132],[142,142],[323,160],[369,170],[346,180],[96,189]]"
              :key="x" :cx="x" :cy="y" r="3.5" fill="var(--surface)" />
          </g>
          <path d="M60 150H417" stroke="var(--signal-color)" stroke-width="1.8" />
          <circle cx="417" cy="150" r="4" fill="var(--signal-color)" />
          <circle cx="417" cy="150" r="10" stroke="var(--signal-color)" stroke-opacity=".3" />
        </svg>
        <a class="ck-primary" :href="withBase('/guide/getting-started')">
          Get started <svg aria-hidden="true"><use href="#lu-arrow-right" /></svg>
        </a>
      </div>
      <nav aria-label="SDK installation guides">
        <a v-for="lang in LANG_ITEMS" :key="lang.id" class="ck-sdk-link"
          :href="withBase(lang.docsHref + '#install')" :aria-label="'Install the ' + (lang.platform || lang.label) + ' SDK'">
          <svg aria-hidden="true"><use :href="lang.platformIcon || lang.icon" /></svg>
          {{ lang.platform || lang.label }}
        </a>
      </nav>
    </div>
  </section>
</template>

<style scoped>
.ck-start {
  position: relative;
  overflow: clip;
  border-top: 1px solid var(--line);
  text-align: center;
}
.ck-start::before {
  content: '';
  position: absolute;
  inset: 0;
  background: radial-gradient(circle, currentColor .8px, transparent 1px) center / 18px 18px;
  opacity: .14;
  mask-image: linear-gradient(to right, black, transparent 34%, transparent 66%, black);
}
.ck-traces {
  position: absolute;
  top: 50%;
  translate: 0 -50%;
  width: min(34%, 560px);
  height: auto;
  color: color-mix(in srgb, var(--ink) 20%, var(--surface));
  mask-image: linear-gradient(90deg, transparent 5%, black 80%);
  pointer-events: none;
}
.ck-traces.left { right: 66%; }
.ck-traces.right { left: 66%; transform: scaleX(-1); }
.ck-start-content { position: relative; padding-block: clamp(64px, 6vw, 94px) clamp(44px, 4.7vw, 72px); }
.ck-start h2 { padding-inline: 20px; font-size: clamp(38px, 4.1vw, 56px); }
.ck-start h2 span { color: var(--signal-color); }
.ck-start .ck-actions { position: relative; justify-content: center; margin-top: 28px; }
.ck-start nav { display: flex; justify-content: center; flex-wrap: wrap; margin-top: 35px; gap: 0 clamp(16px, 2.8vw, 40px); }
.ck-sdk-link {
  display: inline-flex;
  align-items: center;
  gap: 9px;
  min-height: 44px;
  font-weight: 520;
  font-size: 14px;
  letter-spacing: -.016em;
  color: var(--muted);
}
.ck-sdk-link svg { width: 19px; height: 19px; fill: currentColor; }
.ck-sdk-link:hover { color: var(--ink); text-decoration: underline; text-underline-offset: 4px; }
.ck-sdk-link:hover svg { color: var(--signal-color); }
@media (max-width: 920px) {
  .ck-traces { width: 29%; }
  .ck-traces.left { right: 71%; }
  .ck-traces.right { left: 71%; }
}
@media (max-width: 760px) {
  .ck-start-content { padding-block: 48px 36px; }
  .ck-start nav { width: calc(100% - 32px); max-width: 385px; margin: 24px auto 0; column-gap: 24px; }
  .ck-traces { width: calc(50% - 82px); height: 150px; }
  .ck-traces.left { right: calc(50% + 82px); }
  .ck-traces.right { left: calc(50% + 82px); }
  .ck-start h2 { max-width: 12em; margin-inline: auto; }
}
@media (max-width: 440px) {
  .ck-start nav { column-gap: 19px; }
  .ck-sdk-link { font-size: 13px; gap: 6px; }
  .ck-sdk-link svg { width: 16px; height: 16px; }
}
</style>
