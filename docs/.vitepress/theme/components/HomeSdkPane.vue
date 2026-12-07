<script setup lang="ts">
import { onUnmounted, ref, toRef, watch } from 'vue'
import { withBase } from 'vitepress'
import { highlightCode, type Action, type Sdk } from './homeData'

const props = defineProps<{ title: string, options: Sdk[], snippet: string, action: Action }>()
const current = defineModel<Sdk>({ required: true })
const snippet = toRef(props, 'snippet')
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
</script>

<template>
  <div class="ck-editor">
    <div class="ck-editor-bar">
      <h3>{{ title }}</h3>
      <a class="ck-link" :href="withBase(action === 'install' ? current.guide.split('#')[0] + '#install' : current.guide)">
        {{ current.label }} guide <svg aria-hidden="true"><use href="#lu-arrow-right" /></svg>
      </a>
    </div>
    <div class="ck-editor-tabs">
      <div class="ck-langs" role="tablist" :aria-label="title">
        <button v-for="sdk in options" :id="'ck-lang-' + sdk.id" :key="sdk.id" type="button" role="tab"
          :aria-selected="current.id === sdk.id" :aria-controls="'ck-code-' + options[0].id"
          :tabindex="current.id === sdk.id ? 0 : -1" @click="current = sdk">
          <svg aria-hidden="true" :class="{ globe: sdk.id === 'web' }"><use :href="sdk.icon" /></svg>{{ sdk.label }}
        </button>
      </div>
      <button type="button" class="ck-copy" :aria-label="copyLabel + ' ' + current.label + ' code'" @click="copySnippet">
        <svg aria-hidden="true"><use :href="copyLabel === 'Copied' ? '#lu-check' : '#lu-copy'" /></svg>
        <span aria-live="polite">{{ copyLabel }}</span>
      </button>
    </div>
    <pre :id="'ck-code-' + options[0].id" role="tabpanel" tabindex="0" :aria-labelledby="'ck-lang-' + current.id + ' ck-op-' + action"><code
      ref="code" v-html="highlightCode(snippet, current.id)" /></pre>
  </div>
</template>
