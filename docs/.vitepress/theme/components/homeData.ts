// Pure ASCII homepage code snippets, packages table, and minimal highlighter.

export type LangId = 'kotlin' | 'swift' | 'ts' | 'python' | 'rust'
export type ActionId = 'send' | 'request' | 'stream'

export interface ActionDef {
  id: ActionId
  label: string
  opcode: string
  hint: string
}

export const ACTION_DEFS: ActionDef[] = [
  { id: 'send', label: 'Send', opcode: 'DATA 0x01', hint: 'Message or broadcast' },
  { id: 'request', label: 'Request', opcode: 'REQ / RESP 0x02', hint: 'Async RPC' },
  { id: 'stream', label: 'Stream', opcode: 'STREAM 0x04', hint: '0-RTT binary chunks' },
]

export interface SnippetEntry {
  code: string
  note: string
}

export interface LangItem {
  id: LangId
  label: string
  meta: string
  icon: string
  docsHref: string
  installKind: 'shell' | 'config'
  installPrefix: string
  install: string
  snippets: Record<ActionId, SnippetEntry>
}

export const LANG_ITEMS: LangItem[] = [
  {
    id: 'kotlin',
    label: 'Android',
    meta: 'Kotlin',
    icon: '#si-android',
    docsHref: '/sdks/android',
    installKind: 'config',
    installPrefix: 'Gradle',
    install: 'debugImplementation("dev.mobra.connekt:connekt-sdk:0.2.0")',
    snippets: {
      send: {
        code: 'Connekt.channel("cmd").post("""{"theme":"dark"}""")',
        note: 'Auto-starts over USB in debug builds. Zero setup required.',
      },
      request: {
        code: 'val reply = Connekt.channel("echo").request("ping")',
        note: 'Suspends cleanly until the target replies or times out.',
      },
      stream: {
        code: 'val out = Connekt.channel("files").openStream()\nout.write(fileBytes); out.close()',
        note: '64 KiB chunked streams with backpressure and early receiver reject.',
      },
    },
  },
  {
    id: 'swift',
    label: 'iOS',
    meta: 'Swift',
    icon: '#si-apple',
    docsHref: '/sdks/ios',
    installKind: 'config',
    installPrefix: 'SwiftPM',
    install: '.package(url: "https://github.com/K0ST/Connekt.git", from: "0.2.0")',
    snippets: {
      send: {
        code: 'Connekt.channel("cmd").post(#"{"theme":"dark"}"#)',
        note: 'Connects over usbmuxd with zero Local Network permission prompt.',
      },
      request: {
        code: 'let reply = try await Connekt.channel("echo").request("ping")',
        note: 'Native Swift async/await RPC with structured cancellation.',
      },
      stream: {
        code: 'let out = try await Connekt.channel("files").openStream()\ntry await out.writeFrom(fileURL: fileURL); out.close()',
        note: 'Streams directly from disk with bounded memory usage.',
      },
    },
  },
  {
    id: 'ts',
    label: 'TypeScript',
    meta: 'Node / Web',
    icon: '#si-typescript',
    docsHref: '/sdks/typescript',
    installKind: 'shell',
    installPrefix: '$',
    install: 'npm install @connekt/client',
    snippets: {
      send: {
        code: 'await client.channel("cmd").broadcast(\'{"theme":"dark"}\')',
        note: 'Target a single peer_id, a subset array, or broadcast to all.',
      },
      request: {
        code: 'const reply = await client.channel("echo").requestTo(peerId, "ping")',
        note: 'Zero-dependency ESM SDK for Node 22.6+, Electron, and browsers.',
      },
      stream: {
        code: 'const out = client.channel("files").openStream(peerId)\nawait out.write(fileBytes); out.close()',
        note: 'Zero-copy Hub fan-out when streaming to multiple peers at once.',
      },
    },
  },
  {
    id: 'python',
    label: 'Python',
    meta: 'Host / QA',
    icon: '#si-python',
    docsHref: '/sdks/python',
    installKind: 'shell',
    installPrefix: '$',
    install: 'pip install connekt',
    snippets: {
      send: {
        code: 'client.channel("cmd").broadcast(\'{"theme":"dark"}\')',
        note: 'Pure Python stdlib client for QA scripts and desktop tooling.',
      },
      request: {
        code: 'reply = client.channel("echo").request_to(peer_id, "ping")',
        note: 'Synchronous RPC with per-call timeout_ms and typed errors.',
      },
      stream: {
        code: 'with client.channel("files").open_stream(peer_id) as out:\n    out.write(file_bytes)',
        note: 'Context-managed stream closes cleanly or aborts automatically on error.',
      },
    },
  },
  {
    id: 'rust',
    label: 'Rust',
    meta: 'Core Hub',
    icon: '#si-rust',
    docsHref: '/sdks/rust',
    installKind: 'shell',
    installPrefix: '$',
    install: 'cargo add connekt-core',
    snippets: {
      send: {
        code: 'hub.channel("cmd").broadcast(r#"{"theme":"dark"}"#).await?;',
        note: 'Embed the async Tokio Hub directly inside your desktop app or CLI.',
      },
      request: {
        code: 'let reply = hub.channel("echo").request_to(peer, "ping", t).await?;',
        note: 'Zero-copy Bytes framing over ADB, usbmuxd, and LAN WebSocket.',
      },
      stream: {
        code: 'let out = hub.channel("files").open_stream(peer, meta).await?;\nout.write(bytes).await?; out.close().await?;',
        note: 'Direct async stream writer backed by per-peer flow control.',
      },
    },
  },
]

export interface PackageRow {
  name: string
  runtime: string
  pkg: string
  registry: string
  href: string
  icon: string
}

export const PACKAGES: PackageRow[] = [
  {
    name: 'Android',
    runtime: 'Kotlin / API 21+',
    pkg: 'dev.mobra.connekt:connekt-sdk:0.2.0',
    registry: 'Maven Central',
    href: '/sdks/android',
    icon: '#si-android',
  },
  {
    name: 'iOS & macOS',
    runtime: 'Swift / iOS 15+',
    pkg: 'github.com/K0ST/Connekt @ 0.2.0',
    registry: 'SwiftPM',
    href: '/sdks/ios',
    icon: '#si-apple',
  },
  {
    name: 'TypeScript & Web',
    runtime: 'Node 22.6+ / Web',
    pkg: '@connekt/client',
    registry: 'npm',
    href: '/sdks/typescript',
    icon: '#si-typescript',
  },
  {
    name: 'Python',
    runtime: '3.9+ / stdlib only',
    pkg: 'connekt',
    registry: 'PyPI',
    href: '/sdks/python',
    icon: '#si-python',
  },
  {
    name: 'Rust Core',
    runtime: 'Tokio async hub',
    pkg: 'connekt-core',
    registry: 'crates.io',
    href: '/sdks/rust',
    icon: '#si-rust',
  },
]

const KEYWORDS: Record<LangId, string[]> = {
  kotlin: ['val', 'var', 'fun', 'if', 'return', 'to'],
  swift: ['let', 'var', 'try', 'await', 'if', 'return'],
  ts: ['const', 'let', 'await', 'async', 'return', 'if'],
  python: ['with', 'as', 'def', 'if', 'return', 'for', 'in'],
  rust: ['let', 'mut', 'async', 'move', 'await'],
}

function escapeHtml(input: string): string {
  return input.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
}

export function highlightCode(code: string, lang: LangId): string {
  const comment = lang === 'python' ? '#[^\\n]*' : '\\/\\/[^\\n]*'
  const str =
    lang === 'kotlin'
      ? '"""[\\s\\S]*?"""|"(?:\\\\.|[^"\\\\])*"'
      : lang === 'swift'
        ? '#"[\\s\\S]*?"#|"(?:\\\\.|[^"\\\\])*"'
        : lang === 'rust'
          ? 'r#"[\\s\\S]*?"#|"(?:\\\\.|[^"\\\\])*"'
          : '"(?:\\\\.|[^"\\\\])*"|\'(?:\\\\.|[^\'\\\\])*\''
  const kw = '\\b(?:' + KEYWORDS[lang].join('|') + ')\\b'
  const fnCall = '\\.(?:[a-z_][A-Za-z0-9_]*)(?=\\()'
  const re = new RegExp(
    '(' + comment + ')|(' + str + ')|(' + kw + ')|(' + fnCall + ')|(\\b[A-Z][A-Za-z0-9_]*\\b)|(\\b\\d[\\d_.]*\\b)',
    'g',
  )
  let out = ''
  let last = 0
  let match: RegExpExecArray | null
  while ((match = re.exec(code)) !== null) {
    out += escapeHtml(code.slice(last, match.index))
    const token = escapeHtml(match[0])
    if (match[1]) out += '<span class="ck-tc">' + token + '</span>'
    else if (match[2]) out += '<span class="ck-ts">' + token + '</span>'
    else if (match[3]) out += '<span class="ck-tk">' + token + '</span>'
    else if (match[4]) out += '.<span class="ck-tf">' + escapeHtml(match[0].slice(1)) + '</span>'
    else if (match[5]) out += '<span class="ck-tt">' + token + '</span>'
    else out += '<span class="ck-tn">' + token + '</span>'
    last = match.index + match[0].length
  }
  out += escapeHtml(code.slice(last))
  return out
}
