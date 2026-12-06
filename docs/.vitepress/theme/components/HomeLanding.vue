<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { withBase } from 'vitepress'
import HomeBusSchematic from './HomeBusSchematic.vue'
import HomeDemo from './HomeDemo.vue'
import HomeStart from './HomeStart.vue'
import HomeWorkflows from './HomeWorkflows.vue'
import { ACTION_DEFS, LANG_ITEMS, highlightCode, type ActionId } from './homeData'

const landing = ref<HTMLElement>()
const paused = ref(false)
let visibility: IntersectionObserver | undefined

onMounted(() => {
  if (!('IntersectionObserver' in window)) return
  visibility = new IntersectionObserver(entries => {
    for (const entry of entries) entry.target.toggleAttribute('data-offscreen', !entry.isIntersecting)
  })
  landing.value?.querySelectorAll('.ck-schematic, .ck-art').forEach(svg => visibility?.observe(svg))
})
onUnmounted(() => visibility?.disconnect())

const selected = ref(0)
const action = ref<ActionId>('send')
const current = computed(() => LANG_ITEMS[selected.value])
const snippet = computed(() => current.value.snippets[action.value])
const code = ref<HTMLElement>()
const copyLabel = ref('Copy')
let timer: ReturnType<typeof setTimeout> | undefined

function resetCopy() {
  clearTimeout(timer)
  copyLabel.value = 'Copy'
}
watch(snippet, resetCopy)
onUnmounted(resetCopy)

async function copySnippet() {
  const text = snippet.value
  resetCopy()
  try {
    await navigator.clipboard.writeText(text)
    if (snippet.value !== text) return
    copyLabel.value = 'Copied'
  } catch {
    if (snippet.value !== text || !code.value) return
    const range = document.createRange()
    range.selectNodeContents(code.value)
    const selection = window.getSelection()
    selection?.removeAllRanges()
    selection?.addRange(range)
    copyLabel.value = 'Selected'
  }
  timer = setTimeout(resetCopy, 2000)
}

function moveTab(event: KeyboardEvent) {
  const tabs = (event.currentTarget as HTMLElement).querySelectorAll<HTMLButtonElement>('[role="tab"]')
  const index = Array.from(tabs).findIndex(tab => tab === event.target)
  const next = (index + 1) % tabs.length
  const previous = (index + tabs.length - 1) % tabs.length
  const positions: Record<string, number> = {
    ArrowRight: next,
    ArrowDown: next,
    ArrowLeft: previous,
    ArrowUp: previous,
    Home: 0,
    End: tabs.length - 1,
  }
  const tab = tabs[positions[event.key]]
  if (!tab) return
  event.preventDefault()
  tab.focus()
  tab.click()
}
</script>

<template>
  <main ref="landing" class="ck-landing" :class="{ 'ck-paused': paused }">
    <svg class="ck-sprite" aria-hidden="true">
      <defs>
        <symbol id="si-android" viewBox="0 0 24 24"><path d="M18.44 5.559q-1.015 1.748-2.028 3.498q-.055-.023-.111-.043a12.1 12.1 0 0 0-8.68.033C7.537 8.897 5.868 6.026 5.6 5.56a1 1 0 0 0-.141-.19a1.104 1.104 0 0 0-1.768 1.298c1.947 3.37-.096-.216 1.948 3.36c.017.03-.495.263-1.393 1.017C2.9 12.176.452 14.772 0 18.99h24a11.7 11.7 0 0 0-.746-3.068a12.1 12.1 0 0 0-2.74-4.184a12 12 0 0 0-2.131-1.687c.66-1.122 1.312-2.256 1.965-3.385a1.11 1.11 0 0 0-.008-1.12a1.1 1.1 0 0 0-.852-.532c-.522-.054-.939.313-1.049.545m-.04 8.46c.395.593.324 1.331-.156 1.65c-.48.32-1.188.1-1.582-.493s-.324-1.33.156-1.65c.473-.316 1.182-.11 1.582.494m-11.193-.492c.48.32.55 1.058.156 1.65c-.394.593-1.103.815-1.584.495c-.48-.32-.55-1.058-.156-1.65c.4-.603 1.109-.811 1.584-.495" /></symbol>
        <symbol id="si-apple" viewBox="0 0 24 24"><path d="M12.152 6.896c-.948 0-2.415-1.078-3.96-1.04c-2.04.027-3.91 1.183-4.961 3.014c-2.117 3.675-.546 9.103 1.519 12.09c1.013 1.454 2.208 3.09 3.792 3.039c1.52-.065 2.09-.987 3.935-.987c1.831 0 2.35.987 3.96.948c1.637-.026 2.676-1.48 3.676-2.948c1.156-1.688 1.636-3.325 1.662-3.415c-.039-.013-3.182-1.221-3.22-4.857c-.026-3.04 2.48-4.494 2.597-4.559c-1.429-2.09-3.623-2.324-4.39-2.376c-2-.156-3.675 1.09-4.61 1.09zM15.53 3.83c.843-1.012 1.4-2.427 1.245-3.83c-1.207.052-2.662.805-3.532 1.818c-.78.896-1.454 2.338-1.273 3.714c1.338.104 2.715-.688 3.559-1.701" /></symbol>
        <symbol id="si-kotlin" viewBox="0 0 24 24"><path d="M24 24H0V0h24L12 12Z" /></symbol>
        <symbol id="si-swift" viewBox="0 0 24 24"><path d="m7.508 0l-.86.002q-.362.001-.724.01q-.198.005-.395.015A9 9 0 0 0 4.348.15A5.5 5.5 0 0 0 2.85.645A5.04 5.04 0 0 0 .645 2.848c-.245.48-.4.972-.495 1.5c-.093.52-.122 1.05-.136 1.576a35 35 0 0 0-.012.724L0 7.508v8.984l.002.862q.002.36.012.722c.014.526.043 1.057.136 1.576c.095.528.25 1.02.495 1.5a5.03 5.03 0 0 0 2.205 2.203c.48.244.97.4 1.498.495c.52.093 1.05.124 1.576.138q.362.01.724.01q.43.003.86.002h8.984l.86-.002q.362 0 .724-.01a10.5 10.5 0 0 0 1.578-.138a5.3 5.3 0 0 0 1.498-.495a5.04 5.04 0 0 0 2.203-2.203c.245-.48.4-.972.495-1.5c.093-.52.124-1.05.138-1.576q.01-.361.01-.722q.003-.431.002-.862V7.508l-.002-.86a34 34 0 0 0-.01-.724a10.5 10.5 0 0 0-.138-1.576a5.3 5.3 0 0 0-.495-1.5A5.04 5.04 0 0 0 21.152.645A5.3 5.3 0 0 0 19.654.15a10.5 10.5 0 0 0-1.578-.138a35 35 0 0 0-.722-.01L16.492 0zm6.035 3.41c4.114 2.47 6.545 7.162 5.549 11.131c-.024.093-.05.181-.076.272l.002.001c2.062 2.538 1.5 5.258 1.236 4.745c-1.072-2.086-3.066-1.568-4.088-1.043a7 7 0 0 1-.281.158l-.02.012l-.002.002c-2.115 1.123-4.957 1.205-7.812-.022a12.57 12.57 0 0 1-5.64-4.838c.649.48 1.35.902 2.097 1.252c3.019 1.414 6.051 1.311 8.197-.002C9.651 12.73 7.101 9.67 5.146 7.191a10.6 10.6 0 0 1-1.005-1.384c2.34 2.142 6.038 4.83 7.365 5.576C8.69 8.408 6.208 4.743 6.324 4.86c4.436 4.47 8.528 6.996 8.528 6.996c.154.085.27.154.36.213q.128-.322.224-.668c.708-2.588-.09-5.548-1.893-7.992z" /></symbol>
        <symbol id="si-typescript" viewBox="0 0 24 24"><path d="M1.125 0C.502 0 0 .502 0 1.125v21.75C0 23.498.502 24 1.125 24h21.75c.623 0 1.125-.502 1.125-1.125V1.125C24 .502 23.498 0 22.875 0zm17.363 9.75q.918 0 1.627.111a6.4 6.4 0 0 1 1.306.34v2.458a4 4 0 0 0-.643-.361a5 5 0 0 0-.717-.26a5.5 5.5 0 0 0-1.426-.2q-.45 0-.819.086a2.1 2.1 0 0 0-.623.242q-.254.156-.393.374a.9.9 0 0 0-.14.49q0 .294.156.529q.156.234.443.444c.287.21.423.276.696.41q.41.203.926.416q.705.296 1.266.628q.561.333.963.753q.402.418.614.957q.213.538.214 1.253q0 .986-.373 1.656a3 3 0 0 1-1.012 1.085a4.4 4.4 0 0 1-1.487.596q-.85.18-1.79.18a10 10 0 0 1-1.84-.164a5.5 5.5 0 0 1-1.512-.493v-2.63a5.03 5.03 0 0 0 3.237 1.2q.5 0 .872-.09q.373-.09.623-.25q.249-.162.373-.38a1.02 1.02 0 0 0-.074-1.089a2.1 2.1 0 0 0-.537-.5a5.6 5.6 0 0 0-.807-.444a28 28 0 0 0-1.007-.436q-1.377-.575-2.053-1.405t-.676-2.005q0-.92.369-1.582q.368-.662 1.004-1.089a4.5 4.5 0 0 1 1.47-.629a7.5 7.5 0 0 1 1.77-.201m-15.113.188h9.563v2.166H9.506v9.646H6.789v-9.646H3.375z" /></symbol>
        <symbol id="si-python" viewBox="0 0 24 24"><path d="M11.858 0c-.978.005-1.913.088-2.736.234C6.7.662 6.26 1.558 6.26 3.21v2.182h5.725v.727H4.111c-1.664 0-3.121 1-3.577 2.903c-.526 2.181-.549 3.542 0 5.82c.407 1.694 1.379 2.902 3.043 2.902h1.969v-2.616c0-1.89 1.635-3.557 3.576-3.557h5.72c1.591 0 2.862-1.31 2.862-2.91v-5.45c0-1.553-1.309-2.718-2.863-2.977A18 18 0 0 0 11.858 0M8.762 1.755c.591 0 1.074.491 1.074 1.095c0 .601-.483 1.087-1.074 1.087A1.08 1.08 0 0 1 7.688 2.85c0-.604.48-1.095 1.074-1.095m9.656 4.364v2.543c0 1.971-1.671 3.63-3.577 3.63H9.122c-1.566 0-2.862 1.34-2.862 2.91v5.452c0 1.551 1.349 2.464 2.862 2.91c1.813.532 3.55.628 5.72 0c1.44-.418 2.862-1.258 2.862-2.91V18.47h-5.719v-.727h8.582c1.664 0 2.284-1.16 2.862-2.903c.598-1.793.573-3.518 0-5.819c-.41-1.656-1.196-2.903-2.862-2.903zm-3.216 13.807a1.08 1.08 0 0 1 1.074 1.088c0 .604-.48 1.094-1.074 1.094c-.592 0-1.075-.49-1.075-1.094c0-.601.483-1.088 1.075-1.088" /></symbol>
        <symbol id="si-rust" viewBox="0 0 24 24"><path d="m23.835 11.703l-1.008-.623l-.028-.294l.866-.807a.348.348 0 0 0-.116-.578l-1.106-.414a9 9 0 0 0-.087-.285l.69-.96a.346.346 0 0 0-.226-.544l-1.166-.19a9 9 0 0 0-.14-.261l.49-1.076a.34.34 0 0 0-.028-.336a.35.35 0 0 0-.3-.154l-1.185.041a7 7 0 0 0-.188-.227l.273-1.153a.347.347 0 0 0-.417-.417l-1.153.273l-.228-.188l.041-1.184a.344.344 0 0 0-.49-.328l-1.076.49l-.262-.14l-.19-1.167a.348.348 0 0 0-.545-.226l-.96.69a9 9 0 0 0-.285-.086L14.597.453a.348.348 0 0 0-.578-.116l-.807.867a9 9 0 0 0-.294-.028L12.295.168a.346.346 0 0 0-.59 0l-.623 1.008l-.294.028L9.98.337a.346.346 0 0 0-.578.116l-.414 1.106l-.285.086l-.959-.69a.348.348 0 0 0-.545.226l-.19 1.167a9 9 0 0 0-.262.14l-1.076-.49a.346.346 0 0 0-.49.328l.041 1.184a8 8 0 0 0-.228.187l-1.153-.272a.347.347 0 0 0-.417.417l.271 1.153l-.186.227l-1.184-.042a.346.346 0 0 0-.328.49l.49 1.077a9 9 0 0 0-.14.262l-1.166.19a.348.348 0 0 0-.226.544l.69.958l-.087.286l-1.106.414a.348.348 0 0 0-.116.578l.866.807a9 9 0 0 0-.028.294l-1.008.623a.344.344 0 0 0 0 .59l1.008.623q.012.147.028.294l-.866.807a.346.346 0 0 0 .116.578l1.106.415q.042.144.087.285l-.69.959a.345.345 0 0 0 .227.544l1.166.19q.069.132.14.262l-.49 1.076a.346.346 0 0 0 .328.49l1.183-.041q.093.115.187.227l-.27 1.154a.346.346 0 0 0 .416.417l1.153-.272q.113.096.228.187l-.041 1.184a.344.344 0 0 0 .49.327l1.076-.49q.13.073.262.14l.19 1.167a.348.348 0 0 0 .545.227l.959-.69a9 9 0 0 0 .285.086l.414 1.107a.345.345 0 0 0 .578.115l.808-.865l.294.03l.623 1.006a.347.347 0 0 0 .59 0l.623-1.007q.148-.013.294-.03l.807.866a.348.348 0 0 0 .578-.115l.414-1.107a9 9 0 0 0 .285-.087l.959.69a.345.345 0 0 0 .545-.226l.19-1.166l.262-.14l1.076.49a.347.347 0 0 0 .49-.328l-.041-1.184a7 7 0 0 0 .227-.187l1.153.272a.347.347 0 0 0 .417-.416l-.272-1.155q.095-.112.187-.227l1.184.041a.344.344 0 0 0 .328-.49l-.49-1.076q.072-.13.141-.262l1.166-.19a.348.348 0 0 0 .226-.544l-.69-.959l.087-.285l1.106-.414a.346.346 0 0 0 .116-.579l-.866-.807q.016-.147.028-.294l1.008-.624a.344.344 0 0 0 0-.589zm-6.742 8.355a.714.714 0 0 1 .299-1.396a.714.714 0 1 1-.3 1.396zm-.342-2.314a.65.65 0 0 0-.771.5l-.358 1.669a8.7 8.7 0 0 1-3.619.78a8.7 8.7 0 0 1-3.695-.815L7.95 18.21a.65.65 0 0 0-.772-.5l-1.473.317a9 9 0 0 1-.761-.898h7.167c.081 0 .136-.014.136-.088v-2.536c0-.074-.054-.088-.136-.088h-2.096v-1.608h2.268c.206 0 1.106.059 1.393 1.209c.09.353.288 1.504.424 1.873c.134.413.683 1.238 1.268 1.238h3.572a1 1 0 0 0 .13-.013a9 9 0 0 1-.813.952zm-9.914 2.28a.714.714 0 1 1-.3-1.396a.714.714 0 0 1 .3 1.396M4.117 8.997a.714.714 0 1 1-1.303.58a.714.714 0 0 1 1.304-.58m-.834 1.981l1.534-.682a.65.65 0 0 0 .33-.858l-.316-.715h1.244v5.602H3.567a8.8 8.8 0 0 1-.284-3.348zm6.734-.543V8.784h2.96c.153 0 1.08.177 1.08.87c0 .574-.712.78-1.296.78zm10.757 1.486q0 .329-.024.651h-.9c-.09 0-.127.059-.127.148v.413c0 .973-.548 1.184-1.03 1.238c-.457.052-.964-.191-1.027-.472c-.27-1.518-.72-1.843-1.43-2.403c.882-.56 1.799-1.386 1.799-2.492c0-1.193-.82-1.945-1.377-2.315c-.783-.516-1.65-.62-1.883-.62H5.468a8.77 8.77 0 0 1 4.907-2.77l1.098 1.152a.65.65 0 0 0 .918.02l1.227-1.173a8.78 8.78 0 0 1 6.004 4.276l-.84 1.898a.65.65 0 0 0 .33.859l1.618.718q.042.43.042.872zm-9.3-9.6a.713.713 0 1 1 .984 1.032a.714.714 0 0 1-.984-1.031m8.339 6.71a.71.71 0 0 1 .939-.362a.714.714 0 1 1-.94.364z" /></symbol>
        <symbol id="lu-globe" viewBox="0 0 24 24"><circle cx="12" cy="12" r="10" /><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20" /><path d="M2 12h20" /></symbol>
        <symbol id="lu-arrow-right" viewBox="0 0 24 24"><path d="M5 12h14" /><path d="m12 5 7 7-7 7" /></symbol>
        <symbol id="lu-copy" viewBox="0 0 24 24"><rect width="14" height="14" x="8" y="8" rx="2" ry="2" /><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" /></symbol>
        <symbol id="lu-check" viewBox="0 0 24 24"><path d="M20 6 9 17l-5-5" /></symbol>
      </defs>
    </svg>

    <section class="ck-hero ck-wrap">
      <div class="ck-intro">
        <p class="ck-eyebrow"><span aria-hidden="true" />Cross-device SDK</p>
        <h1>One hub.<br />Every device<span>.</span></h1>
        <p class="ck-lede">
          Send messages, request data, and transfer files between desktop, Android, iOS, and web apps over USB or Wi-Fi.
        </p>
        <div class="ck-actions">
          <a class="ck-primary" :href="withBase('/guide/getting-started')">
            Get started <svg aria-hidden="true"><use href="#lu-arrow-right" /></svg>
          </a>
          <a class="ck-secondary" :href="withBase('/api')">API reference</a>
        </div>
      </div>
      <HomeBusSchematic />
      <button type="button" class="ck-motion" @click="paused = !paused"
        :aria-label="paused ? 'Play animations' : 'Pause animations'" :title="paused ? 'Play animations' : 'Pause animations'">
        <svg viewBox="0 0 20 20" aria-hidden="true" fill="currentColor">
          <path v-if="paused" d="M6 3.5v13L16 10Z" />
          <path v-else d="M5 4h3.5v12H5zm6.5 0H15v12h-3.5z" />
        </svg>
      </button>
    </section>

    <HomeWorkflows />

    <section id="examples" class="ck-examples ck-wrap" aria-labelledby="ck-example-title">
      <div class="ck-section-head">
        <h2 id="ck-example-title">One API, five languages.</h2>
        <a class="ck-link" :href="withBase(current.docsHref)">
          {{ current.label }} guide <svg aria-hidden="true"><use href="#lu-arrow-right" /></svg>
        </a>
      </div>
      <div class="ck-editor">
        <div class="ck-langs" role="tablist" aria-label="Language" @keydown="moveTab">
          <button v-for="(lang, index) in LANG_ITEMS" :id="'ck-lang-' + lang.id" :key="lang.id"
            role="tab" :aria-selected="selected === index" aria-controls="ck-sample"
            :tabindex="selected === index ? 0 : -1" @click="selected = index">
            <svg aria-hidden="true"><use :href="lang.icon" /></svg>{{ lang.label }}
          </button>
        </div>
        <svg class="ck-weave" viewBox="0 0 640 260" preserveAspectRatio="none" aria-hidden="true">
          <path v-for="i in 32" :key="i"
            :d="`M0 ${126 + i * 5} C260 ${346 - i * 6} 360 ${-106 + i * 13} 680 ${100 + i * 3}`" />
        </svg>
        <div class="ck-editor-bar">
          <div class="ck-operations" role="tablist" aria-label="Action" @keydown="moveTab">
            <button v-for="op in ACTION_DEFS" :id="'ck-op-' + op.id" :key="op.id"
              role="tab" :aria-selected="action === op.id" aria-controls="ck-sample"
              :tabindex="action === op.id ? 0 : -1" @click="action = op.id">
              {{ op.label }}
            </button>
          </div>
          <button type="button" class="ck-copy" :aria-label="copyLabel + ' ' + current.label + ' code'" @click="copySnippet">
            <svg aria-hidden="true"><use :href="copyLabel === 'Copied' ? '#lu-check' : '#lu-copy'" /></svg>
            <span aria-live="polite">{{ copyLabel }}</span>
          </button>
        </div>
        <pre id="ck-sample" role="tabpanel" tabindex="0" :aria-labelledby="'ck-lang-' + current.id + ' ck-op-' + action"><code
          ref="code" v-html="highlightCode(snippet, current.id)" /></pre>
      </div>
    </section>

    <HomeDemo />
    <HomeStart />
  </main>
</template>
