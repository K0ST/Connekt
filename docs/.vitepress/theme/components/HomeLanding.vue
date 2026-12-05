<script setup lang="ts">
import { computed, ref } from 'vue'
import { withBase } from 'vitepress'
import HeroTopology from './HeroTopology.vue'
import { INSTALLS, LANGS, PRIMITIVES, SNIPPETS, highlight, type Lang, type Primitive } from './snippets'

// ---- install box
const installId = ref(INSTALLS[2].id)
const install = computed(() => INSTALLS.find((i) => i.id === installId.value)!)
const copied = ref(false)
async function copyInstall() {
  try {
    await navigator.clipboard.writeText(install.value.cmd)
    copied.value = true
    setTimeout(() => (copied.value = false), 1400)
  } catch {
    /* clipboard unavailable */
  }
}

// ---- primitives x languages
const prim = ref<Primitive>('message')
const lang = ref<Lang>('kotlin')
const langMeta = computed(() => LANGS.find((l) => l.id === lang.value)!)
const code = computed(() => highlight(SNIPPETS[prim.value][lang.value], lang.value))
const lineCount = computed(() => SNIPPETS[prim.value][lang.value].split('\n').length)

// ---- CK v1 frame anatomy (golden test vector)
const FIELDS = [
  { key: 'magic', bytes: 2, hex: '43 4b', label: 'magic', desc: 'Fixed "CK". Mismatch = immediate disconnect.' },
  { key: 'ver', bytes: 1, hex: '01', label: 'ver', desc: 'Protocol version, fixed at 0x01.' },
  { key: 'type', bytes: 1, hex: '10', label: 'type', desc: 'Frame type. 0x10 = DATA, 0x11 REQ, 0x12 RESP, 0x20-0x22 STREAM_*.' },
  { key: 'flags', bytes: 1, hex: '00', label: 'flags', desc: 'Bit 0x01 = IS_ERROR on RESP / STREAM_CLOSE.' },
  { key: 'req', bytes: 4, hex: '00 00 00 00', label: 'req_id', desc: 'RPC correlation id, echoed verbatim on RESP. 0 otherwise.' },
  { key: 'stream', bytes: 4, hex: '00 00 00 00', label: 'stream_id', desc: 'Multiplexing id for STREAM_* frames. 0 otherwise.' },
  { key: 'hlen', bytes: 2, hex: '00 2a', label: 'hdr_len', desc: 'JSON header length: 42 bytes.' },
  { key: 'plen', bytes: 4, hex: '00 00 00 05', label: 'payload_len', desc: 'Opaque payload length: 5 bytes (max 16 MiB).' },
]
const BODY = [
  { key: 'header', label: 'header (JSON)', text: '{"src":"pc","dst":"dev1/appA","ch":"ping"}', desc: 'UTF-8 JSON route header: src, dst / dsts, ch. Omitted on STREAM_CHUNK.' },
  { key: 'payload', label: 'payload', text: 'hello', desc: 'Raw bytes. Never parsed by the Hub - zero-copy fan-out.' },
]
const active = ref<string>('type')
const activeDesc = computed(() => {
  const f = FIELDS.find((x) => x.key === active.value) || BODY.find((x) => x.key === active.value)
  return f ? f.desc : ''
})

// ---- no-op
const noopRelease = ref(false)

const SDKS = [
  { href: '/sdks/android', tag: 'KOTLIN', meta: 'API 21+', name: 'Android', cmd: 'dev.mobra.connekt:connekt-sdk', desc: 'Zero-root ADB reverse auto-init, LAN hot-standby, StateFlow peers.' },
  { href: '/sdks/ios', tag: 'SWIFT', meta: 'iOS 15+ / macOS 13+', name: 'iOS', cmd: 'K0ST/Connekt @ 0.1.0', desc: 'usbmuxd USB transport, optional Bonjour LAN, async/await API.' },
  { href: '/sdks/typescript', tag: 'TS', meta: 'Node / Electron / Browser', name: 'TypeScript & Web', cmd: '@connekt/client', desc: 'Control client, managed Sidecar, and Browser/H5 peer. 0 deps.' },
  { href: '/sdks/python', tag: 'PY', meta: '3.9+ stdlib only', name: 'Python', cmd: 'connekt', desc: 'Control client and sidecar launcher for automation and QA rigs.' },
  { href: '/sdks/rust', tag: 'RS', meta: 'tokio async', name: 'Rust core', cmd: 'connekt-core', desc: 'Embed the full multi-link Hub router inside any Rust binary.' },
  { href: '/api', tag: 'SPEC', meta: 'CK v1', name: 'API & Protocol', cmd: 'unified contract', desc: 'Cross-SDK API matrix, binary framing, and HTTP/WS Control API.' },
]
</script>

<template>
  <div class="ck-landing">
    <!-- ================= HERO ================= -->
    <section class="ck-hero">
      <div class="ck-hero-bg" aria-hidden="true" />
      <div class="ck-wrap ck-hero-grid">
        <div class="ck-hero-copy">
          <a class="ck-status" :href="'https://github.com/K0ST/Connekt/releases/tag/v0.1.0'" target="_blank" rel="noreferrer">
            <span class="ck-pulse" />
            <span>v0.1.0 shipped</span>
            <span class="ck-status-sep">/</span>
            <span class="ck-status-dim">Maven &middot; SwiftPM &middot; npm &middot; PyPI &middot; crates</span>
          </a>

          <h1 class="ck-h1">
            Every device on your desk,<br />
            <span class="ck-h1-accent">one channel away.</span>
          </h1>

          <p class="ck-lede">
            Connekt is a zero-config communication SDK for <b>PC, Android, iOS and Web</b>.
            Plug in a cable and your apps start talking &mdash; messages, RPC and binary streams
            over USB, with silent Wi-Fi failover the moment you unplug.
          </p>

          <div class="ck-cta">
            <a class="ck-btn ck-btn-primary" :href="withBase('/guide/getting-started')">
              Get started <span class="ck-arrow">&rarr;</span>
            </a>
            <a class="ck-btn ck-btn-ghost" :href="withBase('/api')">API reference</a>
            <a class="ck-btn ck-btn-ghost" href="https://github.com/K0ST/Connekt" target="_blank" rel="noreferrer">
              <svg viewBox="0 0 16 16" width="15" height="15" fill="currentColor" aria-hidden="true"><path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.013 8.013 0 0016 8c0-4.42-3.58-8-8-8z"/></svg>
              GitHub
            </a>
          </div>

          <div class="ck-install">
            <div class="ck-install-tabs" role="tablist">
              <button
                v-for="i in INSTALLS"
                :key="i.id"
                role="tab"
                :aria-selected="i.id === installId"
                :class="{ on: i.id === installId }"
                @click="installId = i.id"
              >{{ i.label }}</button>
            </div>
            <div class="ck-install-cmd">
              <span class="ck-prompt">$</span>
              <code>{{ install.cmd }}</code>
              <button class="ck-copy" :class="{ ok: copied }" @click="copyInstall" :aria-label="copied ? 'Copied' : 'Copy command'">
                {{ copied ? 'copied' : 'copy' }}
              </button>
            </div>
          </div>
        </div>

        <div class="ck-hero-visual">
          <HeroTopology />
        </div>
      </div>
    </section>

    <!-- ================= SPEC STRIP ================= -->
    <section class="ck-wrap">
      <div class="ck-specs">
        <div class="ck-spec"><b>5</b><span>native SDKs, one API</span></div>
        <div class="ck-spec"><b>0</b><span>root or config required</span></div>
        <div class="ck-spec"><b>19B</b><span>fixed binary frame header</span></div>
        <div class="ck-spec"><b>0-RTT</b><span>multiplexed streams</span></div>
        <div class="ck-spec"><b>USB&#8644;LAN</b><span>hot-standby failover</span></div>
      </div>
    </section>

    <!-- ================= PRIMITIVES ================= -->
    <section class="ck-wrap ck-sec">
      <header class="ck-sec-head">
        <div class="ck-kicker"><span>//</span> 01 &middot; the api</div>
        <h2 class="ck-h2">Three primitives. Five languages. <span class="ck-dim">Zero surprises.</span></h2>
        <p class="ck-p">
          Every SDK exposes the same <code>channel(name)</code> model with identical semantics,
          value types and error codes. Learn it once &mdash; then switch languages without re-learning anything.
        </p>
      </header>

      <div class="ck-api">
        <div class="ck-api-list">
          <button
            v-for="p in PRIMITIVES"
            :key="p.id"
            class="ck-api-item"
            :class="{ on: p.id === prim }"
            @click="prim = p.id"
          >
            <span class="ck-api-idx">{{ p.index }}</span>
            <span class="ck-api-body">
              <span class="ck-api-title">{{ p.title }}</span>
              <span class="ck-api-frames">{{ p.frames }}</span>
              <span class="ck-api-desc">{{ p.desc }}</span>
            </span>
          </button>
        </div>

        <div class="ck-term">
          <div class="ck-term-bar">
            <span class="tp-dot" /><span class="tp-dot" /><span class="tp-dot" />
            <div class="ck-term-tabs">
              <button
                v-for="l in LANGS"
                :key="l.id"
                :class="{ on: l.id === lang }"
                @click="lang = l.id"
              >{{ l.label }}</button>
            </div>
          </div>
          <div class="ck-term-file">{{ langMeta.file }}</div>
          <div class="ck-term-body">
            <div class="ck-gutter"><span v-for="n in lineCount" :key="n">{{ n }}</span></div>
            <pre><code v-html="code" /></pre>
          </div>
        </div>
      </div>
    </section>

    <!-- ================= ROUTING ================= -->
    <section class="ck-wrap ck-sec">
      <header class="ck-sec-head">
        <div class="ck-kicker"><span>//</span> 02 &middot; transport</div>
        <h2 class="ck-h2">USB when tethered. Wi-Fi when you're not. <span class="ck-dim">Same peer_id.</span></h2>
        <p class="ck-p">
          The Hub merges every live link of a device under a single identity.
          Your code addresses <code>dev1/appA</code> &mdash; Connekt decides how the bytes get there.
        </p>
      </header>

      <div class="ck-flow">
        <div class="ck-flow-col">
          <div class="ck-flow-h">devices</div>
          <div class="ck-chip">Android app <em>dev.mobra.connekt</em></div>
          <div class="ck-chip">iOS app <em>Connekt</em></div>
          <div class="ck-chip">Browser / H5 <em>@connekt/client/peer</em></div>
        </div>
        <div class="ck-flow-pipe" aria-hidden="true"><i /><i /><i /></div>
        <div class="ck-flow-col">
          <div class="ck-flow-h">links</div>
          <div class="ck-chip ck-chip-usb">ADB reverse <em>tcp:19527</em></div>
          <div class="ck-chip ck-chip-usb">usbmuxd <em>loopback tcp</em></div>
          <div class="ck-chip ck-chip-lan">LAN WebSocket <em>UDP / Bonjour discovery</em></div>
        </div>
        <div class="ck-flow-pipe" aria-hidden="true"><i /><i /><i /></div>
        <div class="ck-flow-col ck-flow-hub">
          <div class="ck-flow-h">connekt-hub</div>
          <ul>
            <li><span>&#9656;</span> multi-link merge per peer_id</li>
            <li><span>&#9656;</span> unicast / subset / "*" routing</li>
            <li><span>&#9656;</span> zero-copy payload fan-out</li>
            <li><span>&#9656;</span> P2P relay between devices</li>
            <li><span>&#9656;</span> HTTP + WS Control API :9527</li>
          </ul>
        </div>
      </div>
    </section>

    <!-- ================= WIRE ================= -->
    <section class="ck-wrap ck-sec">
      <header class="ck-sec-head">
        <div class="ck-kicker"><span>//</span> 03 &middot; on the wire</div>
        <h2 class="ck-h2">A frame you can read with <span class="ck-mono-accent">xxd</span>.</h2>
        <p class="ck-p">
          CK v1 is a 19-byte big-endian header, an optional JSON route header and opaque bytes.
          The same encoder runs over TCP and WebSocket, and every SDK is tested byte-for-byte
          against one golden vector. Hover a field.
        </p>
      </header>

      <div class="ck-frame">
        <div class="ck-frame-row">
          <div
            v-for="f in FIELDS"
            :key="f.key"
            class="ck-cell"
            :class="['f-' + f.key, { on: active === f.key }]"
            :style="{ flexGrow: f.bytes }"
            @mouseenter="active = f.key"
            @focus="active = f.key"
            tabindex="0"
          >
            <span class="ck-cell-hex">{{ f.hex }}</span>
            <span class="ck-cell-lbl">{{ f.label }}</span>
            <span class="ck-cell-b">{{ f.bytes }}B</span>
          </div>
        </div>
        <div class="ck-frame-row ck-frame-body">
          <div
            v-for="b in BODY"
            :key="b.key"
            class="ck-cell"
            :class="['f-' + b.key, { on: active === b.key }]"
            @mouseenter="active = b.key"
            @focus="active = b.key"
            tabindex="0"
          >
            <span class="ck-cell-hex">{{ b.text }}</span>
            <span class="ck-cell-lbl">{{ b.label }}</span>
          </div>
        </div>
        <div class="ck-frame-foot">
          <span class="ck-frame-desc"><span class="ck-prompt">&gt;</span> {{ activeDesc }}</span>
          <a class="ck-link" :href="withBase('/protocol')">Read the spec &rarr;</a>
        </div>
      </div>
    </section>

    <!-- ================= NO-OP ================= -->
    <section class="ck-wrap ck-sec">
      <div class="ck-noop">
        <div class="ck-noop-copy">
          <div class="ck-kicker"><span>//</span> 04 &middot; production</div>
          <h2 class="ck-h2">Debug superpowers. <span class="ck-dim">Zero bytes in release.</span></h2>
          <p class="ck-p">
            Swap in <code>connekt-sdk-no-op</code> or <code>ConnektNoOp</code> for release builds.
            Identical API surface, so your code compiles unchanged &mdash; with no sockets,
            no permissions, and no runtime cost.
          </p>
          <div class="ck-switch" role="tablist">
            <button :class="{ on: !noopRelease }" @click="noopRelease = false">debug</button>
            <button :class="{ on: noopRelease }" @click="noopRelease = true">release</button>
          </div>
        </div>
        <div class="ck-term ck-noop-term">
          <div class="ck-term-bar">
            <span class="tp-dot" /><span class="tp-dot" /><span class="tp-dot" />
            <span class="ck-term-name">app/build.gradle.kts</span>
          </div>
          <pre class="ck-noop-pre"><code><span class="t-f">dependencies</span> {
<span :class="['ck-diff', noopRelease ? 'dim' : 'add']">    debugImplementation(<span class="t-s">"dev.mobra.connekt:connekt-sdk:0.1.0"</span>)</span>
<span :class="['ck-diff', noopRelease ? 'add' : 'dim']">    releaseImplementation(<span class="t-s">"dev.mobra.connekt:connekt-sdk-no-op:0.1.0"</span>)</span>
}</code></pre>
          <div class="ck-noop-stats">
            <div><span>transport</span><b>{{ noopRelease ? 'none' : 'adb + lan' }}</b></div>
            <div><span>permissions</span><b>{{ noopRelease ? '0' : 'INTERNET' }}</b></div>
            <div><span>api surface</span><b>identical</b></div>
          </div>
        </div>
      </div>
    </section>

    <!-- ================= SDKS ================= -->
    <section class="ck-wrap ck-sec">
      <header class="ck-sec-head">
        <div class="ck-kicker"><span>//</span> 05 &middot; install</div>
        <h2 class="ck-h2">Pick your side of the cable.</h2>
      </header>
      <div class="ck-sdks">
        <a v-for="s in SDKS" :key="s.href" class="ck-sdk" :href="withBase(s.href)">
          <div class="ck-sdk-top">
            <span class="ck-sdk-tag">{{ s.tag }}</span>
            <span class="ck-sdk-meta">{{ s.meta }}</span>
          </div>
          <div class="ck-sdk-name">{{ s.name }} <span class="ck-arrow">&rarr;</span></div>
          <p>{{ s.desc }}</p>
          <code class="ck-sdk-cmd">{{ s.cmd }}</code>
        </a>
      </div>
    </section>

    <!-- ================= FINAL CTA ================= -->
    <section class="ck-wrap ck-sec">
      <div class="ck-final">
        <div class="ck-final-term">
          <div><span class="ck-prompt">$</span> ./connekt-hub</div>
          <div class="ck-out">listening on 0.0.0.0:9527 &middot; adb: watching &middot; usbmuxd: watching</div>
          <div class="ck-out">peer online &nbsp;dev1/appA &nbsp;<em class="u">usb</em></div>
          <div class="ck-out">peer online &nbsp;iphone/appB <em class="u">usb</em></div>
          <div><span class="ck-prompt">$</span> <span class="ck-caret" /></div>
        </div>
        <div class="ck-final-copy">
          <h2 class="ck-h2">Plug in. Connekt. Ship.</h2>
          <p class="ck-p">Five minutes from install to your first cross-device message.</p>
          <div class="ck-cta">
            <a class="ck-btn ck-btn-primary" :href="withBase('/guide/getting-started')">Get started <span class="ck-arrow">&rarr;</span></a>
            <a class="ck-btn ck-btn-ghost" :href="withBase('/guide/architecture')">Architecture</a>
          </div>
        </div>
      </div>
    </section>
  </div>
</template>
