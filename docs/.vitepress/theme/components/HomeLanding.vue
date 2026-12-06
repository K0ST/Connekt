<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue'
import { withBase } from 'vitepress'
import HomeBusSchematic from './HomeBusSchematic.vue'
import { LANG_ITEMS, PACKAGES, highlightCode, type LangId } from './homeData'

type CopyState = 'idle' | 'copied' | 'fallback'

const activeLang = ref<LangId>('kotlin')
const currentItem = computed(() => LANG_ITEMS.find((l) => l.id === activeLang.value) || LANG_ITEMS[0])
const highlighted = computed(() => highlightCode(currentItem.value.raw, currentItem.value.id))
const lineCount = computed(() => currentItem.value.raw.split('\n').length)

const tabRefs = ref<(HTMLButtonElement | null)[]>([])
const codeEl = ref<HTMLElement | null>(null)
const installEl = ref<HTMLElement | null>(null)

const codeCopyState = ref<CopyState>('idle')
const installCopyState = ref<CopyState>('idle')
const liveAnnouncement = ref('')

let codeTimer: ReturnType<typeof setTimeout> | null = null
let installTimer: ReturnType<typeof setTimeout> | null = null

function clearCopyStates() {
  if (codeTimer) clearTimeout(codeTimer)
  if (installTimer) clearTimeout(installTimer)
  codeTimer = null
  installTimer = null
  codeCopyState.value = 'idle'
  installCopyState.value = 'idle'
}

watch(activeLang, () => {
  clearCopyStates()
})

onUnmounted(() => {
  clearCopyStates()
})

function selectElementText(el: HTMLElement | null) {
  if (!el || typeof window === 'undefined') return
  const selection = window.getSelection()
  if (!selection) return
  const range = document.createRange()
  range.selectNodeContents(el)
  selection.removeAllRanges()
  selection.addRange(range)
}

async function copyText(target: 'code' | 'install') {
  const isCode = target === 'code'
  const text = isCode ? currentItem.value.raw : currentItem.value.install
  const stateRef = isCode ? codeCopyState : installCopyState
  const el = isCode ? codeEl.value : installEl.value

  if (isCode && codeTimer) clearTimeout(codeTimer)
  if (!isCode && installTimer) clearTimeout(installTimer)

  try {
    if (!navigator.clipboard || typeof navigator.clipboard.writeText !== 'function') {
      throw new Error('Clipboard API unavailable')
    }
    await navigator.clipboard.writeText(text)
    stateRef.value = 'copied'
    liveAnnouncement.value = isCode ? 'Copied code snippet.' : 'Copied install snippet.'
  } catch {
    stateRef.value = 'fallback'
    selectElementText(el)
    liveAnnouncement.value = 'Clipboard unavailable. Text selected; press Ctrl+C or Cmd+C.'
  }

  const timer = setTimeout(() => {
    stateRef.value = 'idle'
  }, 2000)
  if (isCode) codeTimer = timer
  else installTimer = timer
}

function onTabKeydown(event: KeyboardEvent, index: number) {
  const last = LANG_ITEMS.length - 1
  let nextIndex = index
  if (event.key === 'ArrowDown' || event.key === 'ArrowRight') {
    nextIndex = index === last ? 0 : index + 1
  } else if (event.key === 'ArrowUp' || event.key === 'ArrowLeft') {
    nextIndex = index === 0 ? last : index - 1
  } else if (event.key === 'Home') {
    nextIndex = 0
  } else if (event.key === 'End') {
    nextIndex = last
  } else {
    return
  }
  event.preventDefault()
  activeLang.value = LANG_ITEMS[nextIndex].id
  tabRefs.value[nextIndex]?.focus()
}

function copyButtonLabel(state: CopyState, idleLabel: string): string {
  if (state === 'copied') return 'COPIED'
  if (state === 'fallback') return 'SELECTED'
  return idleLabel
}
</script>

<template>
  <div class="ck-landing">
    <!-- Official Open-Source Icon Symbols (Simple Icons CC0 + Lucide ISC) -->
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
        <symbol id="lu-usb" viewBox="0 0 24 24"><circle cx="10" cy="7" r="1" /><circle cx="4" cy="20" r="1" /><path d="M4.7 19.3 19 5" /><path d="m21 3-3 1 2 2Z" /><path d="M9.26 7.68 5 12l2 5" /><path d="m10 14 5 2 3.5-3.5" /><path d="m18 12 1-1 1 1-1 1Z" /></symbol>
        <symbol id="lu-wifi" viewBox="0 0 24 24"><path d="M12 20h.01" /><path d="M2 8.82a15 15 0 0 1 20 0" /><path d="M5 12.859a10 10 0 0 1 14 0" /><path d="M8.5 16.429a5 5 0 0 1 7 0" /></symbol>
        <symbol id="lu-cable" viewBox="0 0 24 24"><path d="M17 21v-2a1 1 0 0 1-1-1v-1a2 2 0 0 1 2-2h2a2 2 0 0 1 2 2v1a1 1 0 0 1-1 1" /><path d="M19 15V6.5a1 1 0 0 0-7 0v11a1 1 0 0 1-7 0V9" /><path d="M21 21v-2h-4" /><path d="M3 5h4V3" /><path d="M7 5a1 1 0 0 1 1 1v1a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V6a1 1 0 0 1 1-1V3" /></symbol>
        <symbol id="lu-network" viewBox="0 0 24 24"><rect x="16" y="16" width="6" height="6" rx="1" /><rect x="2" y="16" width="6" height="6" rx="1" /><rect x="9" y="2" width="6" height="6" rx="1" /><path d="M5 16v-3a1 1 0 0 1 1-1h12a1 1 0 0 1 1 1v3" /><path d="M12 12V8" /></symbol>
        <symbol id="lu-layers" viewBox="0 0 24 24"><path d="m12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83Z" /><path d="m2 12 8.58 3.91a2 2 0 0 0 1.66 0L22 12" /><path d="m2 17 8.58 3.91a2 2 0 0 0 1.66 0L22 17" /></symbol>
        <symbol id="lu-shield" viewBox="0 0 24 24"><path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z" /><path d="m9 12 2 2 4-4" /></symbol>
        <symbol id="lu-cpu" viewBox="0 0 24 24"><rect width="16" height="16" x="4" y="4" rx="2" /><rect width="6" height="6" x="9" y="9" rx="1" /><path d="M15 2v2" /><path d="M15 20v2" /><path d="M2 15h2" /><path d="M2 9h2" /><path d="M20 15h2" /><path d="M20 9h2" /><path d="M9 2v2" /><path d="M9 20v2" /></symbol>
        <symbol id="lu-unlink" viewBox="0 0 24 24"><path d="m18.84 12.25 1.72-1.71h-.02a5.004 5.004 0 0 0-.12-7.07 5.006 5.006 0 0 0-6.95 0l-1.72 1.71" /><path d="m5.17 11.75-1.71 1.71a5.004 5.004 0 0 0 .12 7.07 5.006 5.006 0 0 0 6.95 0l1.71-1.71" /><line x1="8" x2="8" y1="2" y2="5" /><line x1="2" x2="5" y1="8" y2="8" /><line x1="16" x2="16" y1="19" y2="22" /><line x1="19" x2="22" y1="16" y2="16" /></symbol>
        <symbol id="lu-arrow-right" viewBox="0 0 24 24"><path d="M5 12h14" /><path d="m12 5 7 7-7 7" /></symbol>
        <symbol id="lu-copy" viewBox="0 0 24 24"><rect width="14" height="14" x="8" y="8" rx="2" ry="2" /><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" /></symbol>
        <symbol id="lu-check" viewBox="0 0 24 24"><path d="M20 6 9 17l-5-5" /></symbol>
      </defs>
    </svg>

    <!-- 1. HERO -->
    <section class="ck-hero">
      <div class="ck-hero-ambient" aria-hidden="true" />
      <div class="ck-wrap">
        <div class="ck-hero-header">
          <div class="ck-hero-brand">
            <svg viewBox="11.115 11.115 41.771 41.771" aria-hidden="true">
              <defs>
                <clipPath id="ck-hb-vb"><path d="M0 0H64L32 32Z M0 64H64L32 32Z" /></clipPath>
                <clipPath id="ck-hb-hb"><path d="M0 0V64L32 32Z M64 0V64L32 32Z" /></clipPath>
                <mask id="ck-hb-ma" maskUnits="userSpaceOnUse" x="0" y="0" width="64" height="64">
                  <rect width="64" height="64" fill="#fff" />
                  <g clip-path="url(#ck-hb-vb)">
                    <rect x="10" y="22" width="44" height="20" rx="10" transform="rotate(-45 32 32)" fill="none" stroke="#000" stroke-width="10" />
                  </g>
                </mask>
                <mask id="ck-hb-mb" maskUnits="userSpaceOnUse" x="0" y="0" width="64" height="64">
                  <rect width="64" height="64" fill="#fff" />
                  <g clip-path="url(#ck-hb-hb)">
                    <rect x="10" y="22" width="44" height="20" rx="10" transform="rotate(45 32 32)" fill="none" stroke="#000" stroke-width="10" />
                  </g>
                </mask>
              </defs>
              <g fill="none" stroke-width="4.8">
                <g mask="url(#ck-hb-ma)" stroke="currentColor">
                  <rect x="10" y="22" width="44" height="20" rx="10" transform="rotate(45 32 32)" />
                </g>
                <g mask="url(#ck-hb-mb)" stroke="#FF5A1F">
                  <rect x="10" y="22" width="44" height="20" rx="10" transform="rotate(-45 32 32)" />
                </g>
              </g>
            </svg>
            <span>Connekt</span>
          </div>

          <h1 class="ck-h1">
            <span class="ck-line-1">Cross-device communication,</span><br />
            <span class="ck-line-2">zero boilerplate<em>.</em></span>
          </h1>

          <p class="ck-lede">
            One local Hub and channel API for PC, Android, iOS, and Web.<br />
            <strong>USB by default</strong>, with optional <strong>Wi-Fi handover</strong> when you unplug.
          </p>

          <div class="ck-actions">
            <a class="ck-btn-primary" :href="withBase('/guide/getting-started')">
              Get Started
              <svg fill="none" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><use href="#lu-arrow-right" /></svg>
            </a>
            <a class="ck-btn-secondary" :href="withBase('/api')">API Reference</a>
          </div>
        </div>

        <HomeBusSchematic />
      </div>
    </section>

    <!-- 2. CODE: ONE CHANNEL API -->
    <section class="ck-band">
      <div class="ck-wrap ck-code-split">
        <div>
          <div class="ck-sec-kicker">ONE CHANNEL API</div>
          <h2 class="ck-sec-title">Messages, RPC, and streams.<br />Five runtimes.</h2>
          <p class="ck-sec-desc">
            Send messages, await replies, and stream binary files with the same primitives on every platform.
          </p>

          <div class="ck-lang-list" role="tablist" aria-label="SDK languages">
            <button
              v-for="(item, idx) in LANG_ITEMS"
              :id="'ck-tab-' + item.id"
              :key="item.id"
              :ref="(el) => { tabRefs[idx] = el as HTMLButtonElement | null }"
              type="button"
              role="tab"
              :aria-selected="activeLang === item.id"
              :aria-controls="'ck-panel-' + item.id"
              :tabindex="activeLang === item.id ? 0 : -1"
              class="ck-lang-btn"
              :class="{ active: activeLang === item.id }"
              @click="activeLang = item.id"
              @keydown="onTabKeydown($event, idx)"
            >
              <span class="ck-lang-left">
                <svg aria-hidden="true"><use :href="item.icon" /></svg>{{ item.label }}
              </span>
              <span class="ck-lang-meta">{{ item.meta }}</span>
            </button>
          </div>
        </div>

        <div
          :id="'ck-panel-' + currentItem.id"
          class="ck-code-panel"
          role="tabpanel"
          :aria-labelledby="'ck-tab-' + currentItem.id"
        >
          <div class="ck-code-top">
            <span class="ck-code-top-left">
              <span>{{ currentItem.file }}</span>
              <span class="ck-code-top-tag">{{ currentItem.tag }}</span>
            </span>
            <button
              type="button"
              class="ck-copy-btn"
              :class="{ done: codeCopyState === 'copied', warn: codeCopyState === 'fallback' }"
              :aria-label="'Copy ' + currentItem.label + ' example'"
              @click="copyText('code')"
            >
              <svg aria-hidden="true"><use :href="codeCopyState === 'copied' ? '#lu-check' : '#lu-copy'" /></svg>
              <span>{{ copyButtonLabel(codeCopyState, 'COPY') }}</span>
            </button>
          </div>

          <div class="ck-code-body-wrap">
            <div class="ck-gutter" aria-hidden="true">
              <span v-for="n in lineCount" :key="n">{{ n }}</span>
            </div>
            <pre class="ck-code-pre"><code ref="codeEl" v-html="highlighted" /></pre>
          </div>

          <div class="ck-code-install">
            <span class="ck-install-text">
              <span
                :class="currentItem.installKind === 'shell' ? 'ck-prompt' : 'ck-config-badge'"
                aria-hidden="true"
              >{{ currentItem.installPrefix }}</span><code ref="installEl">{{ currentItem.install }}</code>
            </span>
            <button
              type="button"
              class="ck-copy-btn"
              :class="{ done: installCopyState === 'copied', warn: installCopyState === 'fallback' }"
              :aria-label="currentItem.installKind === 'shell' ? 'Copy install command' : 'Copy dependency line'"
              @click="copyText('install')"
            >
              <svg aria-hidden="true"><use :href="installCopyState === 'copied' ? '#lu-check' : '#lu-copy'" /></svg>
              <span>{{ copyButtonLabel(installCopyState, 'COPY') }}</span>
            </button>
          </div>
          <span class="ck-sr-only" aria-live="polite">{{ liveAnnouncement }}</span>
        </div>
      </div>
    </section>

    <!-- 3. CORE CAPABILITIES -->
    <section class="ck-band ck-band-features">
      <div class="ck-wrap">
        <div class="ck-features-head">
          <div class="ck-sec-kicker">CAPABILITIES</div>
          <h2 class="ck-sec-title">Built for real device workflows.</h2>
        </div>

        <div class="ck-pillars">
          <article class="ck-pillar">
            <div class="ck-pillar-head">
              <span class="ck-pillar-glyph" aria-hidden="true"><svg><use href="#lu-cable" /></svg></span>
              <span class="ck-pillar-num">01</span>
            </div>
            <h3>USB-first + optional Wi-Fi handover</h3>
            <p>Bridges Android via ADB reverse and iOS via usbmuxd without root. Enable <code>enableLan</code> for warm Wi-Fi failover with sequence replay and automatic USB failback.</p>
            <div class="ck-pillar-tags">ADB &middot; USBMUXD &middot; ZERO-DROP REPLAY</div>
          </article>

          <article class="ck-pillar">
            <div class="ck-pillar-head">
              <span class="ck-pillar-glyph" aria-hidden="true"><svg><use href="#lu-network" /></svg></span>
              <span class="ck-pillar-num">02</span>
            </div>
            <h3>Messages, RPC &amp; 0-RTT streams</h3>
            <p>Target one <code>peer_id</code>, a subset list, or <code>broadcast</code> with zero-copy Hub fan-out. Stream chunked files with backpressure and early receiver <code>reject()</code>.</p>
            <div class="ck-pillar-tags">DATA &middot; REQ / RESP &middot; 64 KIB STREAMS</div>
          </article>

          <article class="ck-pillar">
            <div class="ck-pillar-head">
              <span class="ck-pillar-glyph" aria-hidden="true"><svg><use href="#lu-layers" /></svg></span>
              <span class="ck-pillar-num">03</span>
            </div>
            <h3>Multi-app &amp; multi-device native</h3>
            <p>Run multiple apps on one unrooted phone and multiple browser tabs simultaneously. Each gets its own <code>peer_id</code>, merges USB + LAN links, and relays through the Hub.</p>
            <div class="ck-pillar-tags">MULTI-APP &middot; LINK MERGE &middot; HUB RELAY</div>
          </article>

          <article class="ck-pillar">
            <div class="ck-pillar-head">
              <span class="ck-pillar-glyph" aria-hidden="true"><svg><use href="#lu-shield" /></svg></span>
              <span class="ck-pillar-num">04</span>
            </div>
            <h3>Product isolation &amp; safe defaults</h3>
            <p>Isolate separate products on the same host with <code>app_id</code> and automatic port derivation. Control routes stay loopback-only by default with strict <code>Origin</code> checks and optional Bearer auth.</p>
            <div class="ck-pillar-tags">APP_ID &middot; LOOPBACK &middot; BEARER AUTH</div>
          </article>

          <article class="ck-pillar">
            <div class="ck-pillar-head">
              <span class="ck-pillar-glyph" aria-hidden="true"><svg><use href="#lu-cpu" /></svg></span>
              <span class="ck-pillar-num">05</span>
            </div>
            <h3>Embeddable Rust core or managed Sidecar</h3>
            <p>Embed <code>connekt-core</code> inside Tokio, run <code>connekt-hub</code> standalone, or spawn a headless Sidecar from Node.js, Electron, or Python with zero runtime dependencies.</p>
            <div class="ck-pillar-tags">CONNEKT-CORE &middot; SIDECAR &middot; ZERO-DEP</div>
          </article>

          <article class="ck-pillar">
            <div class="ck-pillar-head">
              <span class="ck-pillar-glyph" aria-hidden="true"><svg><use href="#lu-unlink" /></svg></span>
              <span class="ck-pillar-num">06</span>
            </div>
            <h3>Drop-in Release No-Op SDKs</h3>
            <p>Link <code>connekt-sdk-no-op</code> (Android) or <code>ConnektNoOp</code> (iOS) in production builds to strip permissions, <code>ContentProvider</code>, background threads, and network sockets.</p>
            <div class="ck-pillar-tags">NO-OP &middot; ZERO PERMISSIONS &middot; ZERO OVERHEAD</div>
          </article>
        </div>
      </div>
    </section>

    <!-- 4. PACKAGES INDEX -->
    <section class="ck-band ck-band-packages">
      <div class="ck-wrap">
        <div class="ck-index-head">
          <div>
            <div class="ck-sec-kicker">DISTRIBUTIONS</div>
            <h2 class="ck-sec-title">Packages</h2>
          </div>
          <a class="ck-index-link" :href="withBase('/api')">API Reference &rarr;</a>
        </div>

        <div class="ck-sdk-table">
          <a v-for="pkg in PACKAGES" :key="pkg.href" class="ck-sdk-row" :href="withBase(pkg.href)">
            <span class="ck-sdk-name">
              <svg class="ck-sdk-ico" aria-hidden="true"><use :href="pkg.icon" /></svg>{{ pkg.name }}
            </span>
            <span class="ck-sdk-runtime">{{ pkg.runtime }}</span>
            <span class="ck-sdk-pkg">{{ pkg.pkg }}</span>
            <span class="ck-sdk-reg">{{ pkg.registry }}</span>
            <span class="ck-sdk-go">Docs &rarr;</span>
          </a>
        </div>
      </div>
    </section>
  </div>
</template>
