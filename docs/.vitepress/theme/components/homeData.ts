// Pure ASCII homepage code snippets, packages table, and minimal highlighter.

export type LangId = 'ts' | 'python' | 'kotlin' | 'swift' | 'rust'

export interface LangItem {
  id: LangId
  label: string
  meta: string
  icon: string
  file: string
  tag: string
  snippetBadge: string
  contextNote: string
  installKind: 'shell' | 'config'
  installPrefix: string
  install: string
  guideHref: string
  raw: string
}

export const LANG_ITEMS: LangItem[] = [
  {
    id: 'ts',
    label: 'TypeScript',
    meta: 'Node / Web',
    icon: '#si-typescript',
    file: 'ping.mjs',
    tag: 'NODE 22.6+ CONTROL',
    snippetBadge: 'RUNNABLE SCRIPT',
    contextNote:
      'Build from the main checkout (make build-js && make server), open http://127.0.0.1:9527/m in one tab, then run: node ping.mjs',
    installKind: 'shell',
    installPrefix: '$',
    install: 'npm install /path/to/Connekt/clients/js',
    guideHref: '/sdks/typescript',
    raw: `import { ConnektClient } from "@connekt/client";

// Connects to the Hub started with \`make server\` (main checkout).
const client = await ConnektClient.connect();
try {
  const peer = (await client.refreshPeers()).find(
    (p) => p.platform === "web" && p.transports.length > 0,
  );
  if (!peer) {
    throw new Error("Open http://127.0.0.1:9527/m first.");
  }
  const reply = await client.channel("echo").requestTo(peer.peer_id, "ping");
  console.log(reply.text); // ping
  await client.channel("notice").broadcast("reload");
} finally {
  client.close();
}`,
  },
  {
    id: 'python',
    label: 'Python',
    meta: 'Host / QA',
    icon: '#si-python',
    file: 'ping.py',
    tag: 'PYTHON 3.9+',
    snippetBadge: 'RUNNABLE SCRIPT',
    contextNote:
      'Start the Hub (make server), open http://127.0.0.1:9527/m in one tab, then run: python ping.py',
    installKind: 'shell',
    installPrefix: '$',
    install: 'python -m pip install /path/to/Connekt/clients/python',
    guideHref: '/sdks/python',
    raw: `from connekt import ConnektClient

# Connects to the Hub started with \`make server\` (main checkout).
with ConnektClient("http://127.0.0.1:9527") as client:
    peer = next(
        (p for p in client.refresh_peers() if p.platform == "web" and p.transports),
        None,
    )
    if peer is None:
        raise SystemExit("Open http://127.0.0.1:9527/m first.")
    reply = client.channel("echo").request_to(peer.peer_id, "ping")
    print(reply.text)  # ping
    client.channel("notice").broadcast("reload")`,
  },
  {
    id: 'kotlin',
    label: 'Kotlin',
    meta: 'Android',
    icon: '#si-kotlin',
    file: 'MainActivity.kt',
    tag: 'ANDROID API 21+',
    snippetBadge: 'IN COROUTINE',
    contextNote:
      'Add includeBuild("../Connekt/clients/android") in settings.gradle.kts. Open http://127.0.0.1:9527/ and click Enable demo replies before calling pingComputer().',
    installKind: 'config',
    installPrefix: 'app/build.gradle.kts',
    install: 'debugImplementation("dev.mobra.connekt:connekt-sdk:local")',
    guideHref: '/sdks/android',
    raw: `import dev.mobra.connekt.Connekt

// Call from a coroutine after USB auto-init (enableLan is false by default).
// Enable demo replies at http://127.0.0.1:9527/ or register a PC echo handler.
suspend fun pingComputer(): String {
    if (!Connekt.isConnected) {
        error("Connect USB with debugging enabled and start the Hub.")
    }
    val reply = Connekt.channel("echo").request("ping", timeoutMs = 5_000)
    Connekt.channel("sync").broadcast("reload")
    return reply.text // ping
}`,
  },
  {
    id: 'swift',
    label: 'Swift',
    meta: 'iOS / macOS',
    icon: '#si-swift',
    file: 'ConnektExample.swift',
    tag: 'IOS 15+ / SWIFTPM',
    snippetBadge: 'IN ASYNC TASK',
    contextNote:
      'Link the Connekt product from your local checkout. Open http://127.0.0.1:9527/ and click Enable demo replies before calling pingComputer().',
    installKind: 'config',
    installPrefix: 'Package.swift',
    install: '.package(name: "Connekt", path: "../Connekt")',
    guideHref: '/sdks/ios',
    raw: `import Connekt

// Call once at app startup (USB-only by default; zero Local Network prompt).
func startConnekt() {
    Connekt.start()
}

// Call from an async Task once connected over USB.
func pingComputer() async throws -> String {
    guard Connekt.isConnected else {
        throw ConnektError(.peerOffline, "Start the Hub and connect iPhone over USB.")
    }
    let reply = try await Connekt.channel("echo").request("ping", timeoutMs: 5_000)
    try await Connekt.channel("sync").broadcast("reload")
    return reply.text // ping
}`,
  },
  {
    id: 'rust',
    label: 'Rust',
    meta: 'Core Hub',
    icon: '#si-rust',
    file: 'src/main.rs',
    tag: 'CONNEKT-CORE',
    snippetBadge: 'RUNNABLE BINARY',
    contextNote:
      'Also run: cargo add tokio --features full. Stop any standalone Hub first. This example hosts USB transports; add with_lan_ws() for browsers.',
    installKind: 'shell',
    installPrefix: '$',
    install: 'cargo add --path /path/to/Connekt/server/connekt-core',
    guideHref: '/sdks/rust',
    raw: `use std::time::Duration;
use connekt_core::{AdbConfig, ConnektHub, UsbmuxConfig};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Stop any standalone Hub before embedding a USB Hub in your process.
    let hub = ConnektHub::builder()
        .with_adb(AdbConfig::default())
        .with_usbmux(UsbmuxConfig::default())
        .start().await?;

    let peers = hub.list_peers().await;
    if let Some(peer) = peers.iter().find(|p| !p.transports.is_empty()) {
        hub.channel("notice").send_to(&peer.peer_id, "sync").await?;
        let resp = hub.channel("echo")
            .request_to(&peer.peer_id, "ping", Duration::from_secs(5)).await?;
        println!("{}", String::from_utf8_lossy(&resp));
    } else {
        println!("No USB peers yet. Connect a phone or see the Rust guide.");
    }
    hub.shutdown_and_wait(Duration::from_secs(2)).await;
    Ok(())
}`,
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
    pkg: 'dev.mobra.connekt:connekt-sdk',
    registry: 'Source / Maven',
    href: '/sdks/android',
    icon: '#si-android',
  },
  {
    name: 'iOS & macOS',
    runtime: 'Swift / iOS 15+',
    pkg: 'github.com/K0ST/Connekt',
    registry: 'Source / SwiftPM',
    href: '/sdks/ios',
    icon: '#si-apple',
  },
  {
    name: 'TypeScript & Web',
    runtime: 'Node 22.6+ / Web',
    pkg: '@connekt/client',
    registry: 'Source / npm',
    href: '/sdks/typescript',
    icon: '#si-typescript',
  },
  {
    name: 'Python',
    runtime: '3.9+ / stdlib only',
    pkg: 'connekt',
    registry: 'Source / PyPI',
    href: '/sdks/python',
    icon: '#si-python',
  },
  {
    name: 'Rust Core',
    runtime: 'Tokio async hub',
    pkg: 'connekt-core',
    registry: 'Source / crates.io',
    href: '/sdks/rust',
    icon: '#si-rust',
  },
]

const KEYWORDS: Record<LangId, string[]> = {
  kotlin: ['import', 'val', 'var', 'fun', 'suspend', 'if', 'return', 'to'],
  swift: ['import', 'let', 'var', 'func', 'try', 'await', 'async', 'throws', 'throw', 'guard', 'else', 'if', 'return'],
  ts: ['import', 'from', 'const', 'let', 'await', 'async', 'return', 'if', 'try', 'finally', 'throw', 'new'],
  python: ['from', 'import', 'with', 'as', 'def', 'if', 'else', 'is', 'raise', 'return', 'for', 'in', 'and'],
  rust: ['use', 'let', 'mut', 'async', 'fn', 'move', 'await', 'if', 'else'],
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
