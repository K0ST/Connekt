<script setup lang="ts">
import { nextTick, ref } from 'vue'
import { withBase } from 'vitepress'

const demos = ref([
  {
    name: 'Video streaming',
    file: 'live-video-broadcast',
    title: ['One stream.', 'Four screens'],
    description: 'Live video from a desktop streamed to Android, iOS, and web',
    state: 'poster',
  },
  {
    name: 'Ember Arena',
    file: 'ember-arena',
    title: ['Four players.', 'One game'],
    description: 'Ember Arena, a four-player match across desktop, Android, iOS, and web',
    state: 'poster',
  },
])

let playing: HTMLVideoElement | undefined

function onPlay(event: Event) {
  const video = event.currentTarget as HTMLVideoElement
  if (playing !== video) playing?.pause()
  playing = video
}

async function playDemo(event: MouseEvent, demo: typeof demos.value[number]) {
  const frame = (event.currentTarget as HTMLElement).parentElement
  demo.state = 'player'
  await nextTick()
  frame?.querySelector('video')?.focus({ preventScroll: true })
}
</script>

<template>
  <section id="demos" class="ck-demo" aria-label="Cross-device demos">
    <article v-for="demo in demos" :key="demo.file" :id="demo.file" class="ck-demo-row ck-wrap"
      :aria-labelledby="demo.file + '-title'">
      <div class="ck-demo-intro">
        <p class="ck-eyebrow">
          <svg v-if="demo.file === 'live-video-broadcast'" viewBox="0 0 24 24" fill="none"
            stroke="currentColor" stroke-linecap="round" stroke-width="1.9" aria-hidden="true">
            <circle cx="12" cy="12" r="2" fill="currentColor" />
            <path d="M7.6 7.6a6.2 6.2 0 0 0 0 8.8m8.8-8.8a6.2 6.2 0 0 1 0 8.8M4.8 4.8a10.2 10.2 0 0 0 0 14.4M19.2 4.8a10.2 10.2 0 0 1 0 14.4" />
          </svg>
          <svg v-else viewBox="0 0 25 18" fill="currentColor" aria-hidden="true">
            <path fill-rule="evenodd" d="M4 1H21V3H23V7H25V17H19V15H17V13H8V15H6V17H0V7H2V3H4ZM6 5V7H4V9H6V11H8V9H10V7H8V5ZM16 8V10H18V8ZM19 5V7H21V5Z" />
          </svg>
          {{ demo.name }}
        </p>
        <h2 :id="demo.file + '-title'">{{ demo.title[0] }}<br />{{ demo.title[1] }}<span>.</span></h2>
      </div>
      <div class="ck-film">
        <button v-if="demo.state === 'poster'" type="button" class="ck-poster" @click="playDemo($event, demo)"
          :aria-label="'Play ' + demo.description">
          <img :src="withBase('/videos/' + demo.file + '.jpg')" alt="" width="1920" height="1080" loading="lazy" />
          <span><svg width="26" height="26" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
            <path d="M6 4.8a1 1 0 0 1 1.52-.86l12 7.2a1 1 0 0 1 0 1.72l-12 7.2A1 1 0 0 1 6 19.2Z" />
          </svg></span>
        </button>
        <a v-else-if="demo.state === 'error'" class="ck-link" :href="withBase('/guide/demos#showcase-videos')">
          Video unavailable. See all demos <svg aria-hidden="true"><use href="#lu-arrow-right" /></svg>
        </a>
        <video v-else controls autoplay muted playsinline :src="withBase('/videos/' + demo.file + '.mp4')"
          :aria-label="demo.description" @play="onPlay" @error="demo.state = 'error'" />
      </div>
      <div class="ck-actions">
        <a class="ck-primary" :href="withBase('/guide/demos#build-run')">
          Run the demo <svg aria-hidden="true"><use href="#lu-arrow-right" /></svg>
        </a>
        <a class="ck-source" href="https://github.com/K0ST/Connekt/tree/main/examples" target="_blank" rel="noopener noreferrer">
          View source
          <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 18 18 6M6 6h12v12" /></svg>
        </a>
      </div>
    </article>
  </section>
</template>

<style scoped>
.ck-demo {
  display: grid;
  gap: clamp(64px, 7vw, 104px);
  padding-block: clamp(56px, 6.2vw, 98px);
  border-top: 1px solid var(--line);
}
.ck-demo-row {
  display: grid;
  grid-template-columns: 35fr 60fr;
  column-gap: 5%;
  grid-template-rows: 1fr auto auto 1fr;
  grid-template-areas: ". film" "intro film" "actions film" ". film";
  align-items: center;
}
.ck-demo-row:first-child {
  grid-template-columns: 60fr 35fr;
  grid-template-areas: "film ." "film intro" "film actions" "film .";
}
.ck-demo-intro { grid-area: intro; }
.ck-actions { grid-area: actions; }
.ck-eyebrow svg { width: 23px; height: 21px; }
.ck-eyebrow svg, .ck-demo h2 span { color: var(--signal-color); }
.ck-demo h2 {
  margin-top: 22px;
  font-size: clamp(42px, 4.75vw, 66px);
  letter-spacing: -.06em;
  line-height: 1.03;
}
.ck-actions .ck-source { padding-inline: 10px; gap: 6px; }
.ck-source svg { width: 16px; height: 16px; }
.ck-source:hover { color: var(--muted); }
.ck-film {
  grid-area: film;
  width: 100%;
  position: relative;
  aspect-ratio: 16 / 9;
  display: grid;
  place-items: center;
  overflow: hidden;
  border: 1px solid var(--line);
  border-radius: 16px;
  background: #0a0a0b;
  color: white;
  box-shadow: 0 15px 34px -18px rgb(0 0 0 / 38%);
}
.ck-film video, .ck-poster, .ck-poster img { display: block; width: 100%; height: 100%; }
.ck-film video, .ck-poster { position: absolute; inset: 0; }
.ck-film :focus-visible { outline-offset: -5px; }
.ck-poster span {
  position: absolute;
  inset: 0;
  margin: auto;
  display: grid;
  place-items: center;
  width: clamp(52px, 5.4vw, 74px);
  aspect-ratio: 1;
  color: #131417;
  background: white;
  border-radius: 50%;
  box-shadow: 0 3px 30px rgb(0 0 0 / 35%);
  transition: background .2s, transform .2s;
}
.ck-poster:is(:hover, :focus-visible) span { background: var(--signal-color); }
@media (prefers-reduced-motion: no-preference) {
  .ck-poster:hover span { transform: scale(1.07); }
}
@media (max-width: 1000px) {
  .ck-demo-row { grid-template-columns: 2fr 3fr; column-gap: 3%; }
  .ck-demo-row:first-child { grid-template-columns: 3fr 2fr; }
  .ck-actions { gap: 5px; }
  .ck-actions a { padding-inline: 12px; font-size: 13px; gap: 6px; }
}
@media (max-width: 840px) {
  .ck-demo { padding-block: 48px; gap: 56px; }
  .ck-demo .ck-demo-row {
    grid-template: "intro" auto "film" auto "actions" auto / 100%;
    gap: 26px;
  }
  .ck-eyebrow { justify-content: flex-start; }
  .ck-demo h2 { margin-top: 16px; }
  .ck-actions { margin: 0; gap: 14px; }
  .ck-actions .ck-primary { padding-inline: 16px; }
  .ck-film { border-radius: 10px; }
}
</style>
