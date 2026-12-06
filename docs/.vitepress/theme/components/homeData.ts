// Pure ASCII homepage code snippets, packages table, and minimal highlighter.

export type LangId = 'kotlin' | 'swift' | 'ts' | 'python' | 'rust'

export interface LangItem {
  id: LangId
  label: string
  meta: string
  icon: string
  file: string
  tag: string
  install: string
  raw: string
}

export const LANG_ITEMS: LangItem[] = [
  {
    id: 'kotlin',
    label: 'Kotlin',
    meta: 'Android',
    icon: '#si-kotlin',
    file: 'MainActivity.kt',
    tag: 'ANDROID SDK',
    install: 'debugImplementation("dev.mobra.connekt:connekt-sdk:0.1.0")',
    raw: `// Messages (routed to PC by default, or broadcast to "*")
Connekt.channel("telemetry").post("""{"fps":60}""")
Connekt.channel("sync").send("reload", to = Target.ALL)

// Correlated RPC
val reply = Connekt.channel("echo").request("ping", timeoutMs = 5_000)

// 0-RTT binary stream
Connekt.channel("files")
    .openStream(to = Target.PC, meta = mapOf("mime" to "image/png"))
    .use { it.writeFrom(file.inputStream()) }`,
  },
  {
    id: 'swift',
    label: 'Swift',
    meta: 'iOS / macOS',
    icon: '#si-swift',
    file: 'AppDelegate.swift',
    tag: 'IOS / MACOS SDK',
    install: '.package(url: "https://github.com/K0ST/Connekt.git", from: "0.1.0")',
    raw: `Connekt.start() // USB-only by default, zero Local Network prompt

// Fire-and-forget & broadcast
Connekt.channel("telemetry").post("{\\"fps\\":60}")
try await Connekt.channel("sync").send("reload", to: Target.all)

// Correlated RPC
let reply = try await Connekt.channel("echo").request("ping", timeoutMs: 5_000)

// 0-RTT binary stream
let stream = try await Connekt.channel("files")
    .openStream(to: Target.pc, meta: ["mime": "image/png"])
try await stream.writeFrom(fileURL: fileURL)
stream.close()`,
  },
  {
    id: 'ts',
    label: 'TypeScript',
    meta: 'Node / Web',
    icon: '#si-typescript',
    file: 'host.ts',
    tag: 'NODE / ELECTRON / WEB',
    install: 'npm install @connekt/client',
    raw: `const client = await ConnektClient.connect({ baseUrl: "http://127.0.0.1:9527" });

// Subset multicast & broadcast
await client.channel("notice").send(Target.ALL, "reload");

// Strict 1-to-1 RPC
const resp = await client.channel("echo").request(peerId, "hello");

// 0-RTT binary stream (auto-chunked into 64 KiB frames)
const out = client.channel("files").openStream(peerId, { mime: "image/png" });
await out.write(pngBytes);
out.close();`,
  },
  {
    id: 'python',
    label: 'Python',
    meta: 'Host / QA',
    icon: '#si-python',
    file: 'qa_rig.py',
    tag: 'PYTHON 3.9+',
    install: 'pip install connekt',
    raw: `with ConnektClient("http://127.0.0.1:9527") as client:
    peers = client.refresh_peers()
    client.channel("notice").send(Target.ALL, "reload")

    # Correlated RPC
    resp = client.channel("echo").request(peers[0].peer_id, "hello")

    # 0-RTT binary stream
    with client.channel("files").open_stream(peers[0].peer_id, {"mime": "image/png"}) as s:
        s.write(png_bytes)`,
  },
  {
    id: 'rust',
    label: 'Rust',
    meta: 'Core',
    icon: '#si-rust',
    file: 'main.rs',
    tag: 'CONNEKT-CORE',
    install: 'cargo add connekt-core',
    raw: `let hub = ConnektHub::builder()
    .with_adb(AdbConfig::default())
    .with_usbmux(UsbmuxConfig::default())
    .start().await?;

hub.channel("notice").send(&peer.peer_id, "sync").await?;

let resp = hub.channel("ping")
    .request(&peer.peer_id, "hello", Duration::from_secs(5)).await?;`,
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
    pkg: 'dev.mobra.connekt:connekt-sdk:0.1.0',
    registry: 'Maven Central',
    href: '/sdks/android',
    icon: '#si-android',
  },
  {
    name: 'iOS & macOS',
    runtime: 'Swift / iOS 15+',
    pkg: 'github.com/K0ST/Connekt @ 0.1.0',
    registry: 'SwiftPM',
    href: '/sdks/ios',
    icon: '#si-apple',
  },
  {
    name: 'TypeScript & Web',
    runtime: 'Node / Electron / H5',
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
      : '"(?:\\\\.|[^"\\\\])*"|\'(?:\\\\.|[^\'\\\\])*\''
  const kw = '\\b(?:' + KEYWORDS[lang].join('|') + ')\\b'
  const re = new RegExp(
    '(' + comment + ')|(' + str + ')|(' + kw + ')|(\\b[A-Z][A-Za-z0-9_]*\\b)|(\\b\\d[\\d_.]*\\b)',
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
    else if (match[4]) out += '<span class="ck-tt">' + token + '</span>'
    else out += '<span class="ck-tn">' + token + '</span>'
    last = match.index + match[0].length
  }
  out += escapeHtml(code.slice(last))
  return out
}
