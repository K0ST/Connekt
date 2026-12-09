<script setup lang="ts">
import { computed, ref } from 'vue'
import { withBase } from 'vitepress'
import { preview, previewNote } from '../../sdks'
import { actions, clients, example, hubs, type Action } from './homeData'
import HomeSdkPane from './HomeSdkPane.vue'

const action = ref<Action>('connect')
const hub = ref(hubs[0])
const client = ref(clients[0])
const snippets = computed(() => [
  example(hub.value, client.value, action.value),
  example(client.value, hub.value, action.value),
])

const instructions = {
  install: preview ? previewNote : 'Install one SDK in each project.',
  connect: 'Your desktop app creates the Hub. Clients join it.',
  send: 'Listen on the Hub first, then send a message from the Client.',
  request: 'Register a handler on the Hub. The Client sends “ping” and gets “ping” back.',
  stream: 'Send live JPEG frames from your camera. The Hub prints the size of each video chunk.',
  file: 'Start the receiver on a trusted Client, then send a verified poster to its private inbox.',
}

function moveTab(event: KeyboardEvent) {
  const group = (event.target as HTMLElement).closest('[role="tablist"]')
  if (!group) return
  const tabs = group.querySelectorAll<HTMLButtonElement>('[role="tab"]')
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
  <section id="examples" class="ck-examples" aria-labelledby="ck-example-title" @keydown="moveTab">
    <div class="ck-wrap">
      <div class="ck-section-head">
        <h2 id="ck-example-title">Choose your SDKs.</h2>
        <div class="ck-operations" role="tablist" aria-label="Example">
          <button v-for="(label, key) in actions" :id="'ck-op-' + key" :key="key" type="button"
            role="tab" :aria-selected="action === key" aria-controls="ck-pair"
            :tabindex="action === key ? 0 : -1" @click="action = key">{{ label }}</button>
        </div>
      </div>
      <div id="ck-pair" role="tabpanel" :aria-labelledby="'ck-op-' + action">
        <p class="ck-instruction">
          {{ instructions[action] }}
          <a v-if="action === 'stream'" :href="withBase('/guide/video-stream')">Capture and play video</a>
          <a v-if="action === 'file'" :href="withBase('/file-transfer')">File guide</a>
        </p>
        <div class="ck-panes">
          <HomeSdkPane v-model="hub" title="Hub SDK" :options="hubs" :snippet="snippets[0]" :action="action" />
          <HomeSdkPane v-model="client" title="Client SDK" :options="clients" :snippet="snippets[1]" :action="action" />
        </div>
      </div>
    </div>
  </section>
</template>
