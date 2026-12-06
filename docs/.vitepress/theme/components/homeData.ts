// Pure ASCII homepage code snippets, packages table, and minimal highlighter.

export type LangId = 'kotlin' | 'swift' | 'ts' | 'python' | 'rust'

export interface LangItem {
  id: LangId
  label: string
  meta: string
  icon: string
  file: string
  tag: string
  installKind: 'shell' | 'config'
  installPrefix: string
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
    installKind: 'config',
    installPrefix: 'build.gradle.kts',
    install: 'debugImplementation("dev.mobra.connekt:connekt-sdk:0.2.0")',
    raw: `// Message & broadcast
Connekt.channel("telemetry").post("""{"fps":60}""")
Connekt.channel("sync").broadcast("reload")

// Request / response
val reply = Connekt.channel("echo").request("ping")

// Binary stream
val out = Connekt.channel("files").openStream(meta = mapOf("mime" to "image/png"))
out.write(pngBytes)
out.close()`,
  },
  {
    id: 'swift',
    label: 'Swift',
    meta: 'iOS / macOS',
    icon: '#si-swift',
    file: 'AppDelegate.swift',
    tag: 'IOS / MACOS SDK',
    installKind: 'config',
    installPrefix: 'Package.swift',
    install: '.package(url: "https://github.com/K0ST/Connekt.git", from: "0.2.0")',
    raw: `Connekt.start()

// Message & broadcast
Connekt.channel("telemetry").post("{\\"fps\\":60}")
try await Connekt.channel("sync").broadcast("reload")

// Request / response
let reply = try await Connekt.channel("echo").request("ping")

// Binary stream
let out = try await Connekt.channel("files").openStream(meta: ["mime": "image/png"])
try await out.writeFrom(fileURL: fileURL)
out.close()`,
  },
  {
    id: 'ts',
    label: 'TypeScript',
    meta: 'Node / Web',
    icon: '#si-typescript',
    file: 'host.ts',
    tag: 'NODE / ELECTRON / WEB',
    installKind: 'shell',
    installPrefix: '$',
    install: 'npm install @connekt/client',
    raw: `const client = await ConnektClient.connect();

// Multicast & broadcast
await client.channel("notice").sendTo([peerA, peerB], "sync");
await client.channel("notice").broadcast("reload");

// Request / response
const reply = await client.channel("echo").requestTo(peerId, "ping");

// Binary stream
const out = client.channel("files").openStream(peerId, { mime: "image/png" });
await out.write(pngBytes);
out.close();`,
  },
  {
    id: 'python',
    label: 'Python',
    meta: 'Host / QA',
    icon: '#si-python',
    file: 'host.py',
    tag: 'PYTHON 3.9+',
    installKind: 'shell',
    installPrefix: '$',
    install: 'pip install connekt',
    raw: `with ConnektClient("http://127.0.0.1:9527") as client:
    # Multicast & broadcast
    client.channel("notice").send_to([peer_a, peer_b], "sync")
    client.channel("notice").broadcast("reload")

    # Request / response
    reply = client.channel("echo").request_to(peer_id, "ping")

    # Binary stream
    with client.channel("files").open_stream(peer_id, {"mime": "image/png"}) as out:
        out.write(png_bytes)`,
  },
  {
    id: 'rust',
    label: 'Rust',
    meta: 'Core Hub',
    icon: '#si-rust',
    file: 'main.rs',
    tag: 'CONNEKT-CORE',
    installKind: 'shell',
    installPrefix: '$',
    install: 'cargo add connekt-core',
    raw: `let hub = ConnektHub::builder()
    .with_adb(AdbConfig::default())
    .with_usbmux(UsbmuxConfig::default())
    .start().await?;

// Broadcast & request
hub.channel("notice").broadcast("reload").await?;
let reply = hub.channel("echo").request_to(peer_id, "ping", Duration::from_secs(5)).await?;

// Binary stream
let stream = hub.channel("files").open_stream(peer_id, meta).await?;
stream.write(png_bytes).await?;
stream.close().await?;`,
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
