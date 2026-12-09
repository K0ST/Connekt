import { version } from '../../sdks'

export const actions = {
  install: 'Install',
  connect: 'Connect',
  send: 'Message',
  request: 'Request',
  stream: 'Stream',
  file: 'File',
}

export type Action = keyof typeof actions
export interface Sdk {
  id: 'ts' | 'python' | 'rust' | 'web' | 'kotlin' | 'ios' | 'macos'
  label: string
  icon: string
  guide: string
  snippets: Record<Exclude<Action, 'connect'>, string> & {
    connect: string | ((other: Sdk['id']) => string)
  }
}

export function example(sdk: Sdk, other: Sdk, action: Action) {
  const code = sdk.snippets[action]
  return typeof code === 'function' ? code(other.id) : code
}

// The Rust example uses a fixed loopback address. Node.js and Python print a free port.
const address = '127.0.0.1:9527'

export const hubs: Sdk[] = [
  {
    id: 'ts', label: 'Node.js', icon: '#si-typescript', guide: '/sdks/typescript',
    snippets: {
      install: 'npm install @connekt/hub',
      connect: `import { ConnektHub } from "@connekt/hub";

const hub = await ConnektHub.create();
console.log(hub.url);`,
      send: `hub.channel("chat").onMessage(msg => console.log(msg.text));`,
      request: `hub.channel("echo").onRequest(req => req.payload);`,
      stream: `hub.channel("camera").onStream(async stream => {
  for await (const chunk of stream) {
    console.log("Video bytes", chunk.size);
  }
});`,
      file: `const device = await hub.waitForClient();
await device.channel("assets").sendFile("poster.png");`,
    },
  },
  {
    id: 'python', label: 'Python', icon: '#si-python', guide: '/sdks/python',
    snippets: {
      install: 'python -m pip install connekt-hub',
      connect: `# Run in a Python shell
from connekt_hub import ConnektHub

hub = ConnektHub.create()
print(hub.url)`,
      send: `hub.channel("chat").on_message(lambda msg: print(msg.text))`,
      request: `hub.channel("echo").on_request(lambda req: req.payload)`,
      stream: `def preview(stream):
    for chunk in stream:
        print("Video bytes", len(chunk))

hub.channel("camera").on_stream(preview)`,
      file: `device = hub.wait_for_client()
device.channel("assets").send_file("poster.png")`,
    },
  },
  {
    id: 'rust', label: 'Rust', icon: '#si-rust', guide: '/sdks/rust',
    snippets: {
      install: `cargo add connekt-hub
cargo add tokio --features macros,rt-multi-thread`,
      connect: client => client === 'web' || client === 'macos'
        ? `use connekt_hub::{ConnektHub, LanWsConfig};

let hub = ConnektHub::builder()
    .with_lan_ws(LanWsConfig {
        listen_addr: "${address}".into(),
        ..Default::default()
    })
    .start().await?;`
        : `use connekt_hub::ConnektHub;

let hub = ConnektHub::create().await?;`,
      send: `hub.channel("chat").on_message(|msg| {
    let text = String::from_utf8_lossy(&msg.payload);
    println!("{text}");
}).await;`,
      request: `hub.channel("echo")
    .on_request(|req| async move { Ok(req.payload) })
    .await;`,
      stream: `hub.channel("camera").on_stream(|mut stream| async move {
    while let Some(Ok(chunk)) = stream.recv().await {
        println!("Video bytes {}", chunk.len());
    }
}).await;`,
      file: `// Use your Client's ID from hub.list_peers().await.
hub.channel("assets")
    .send_file_to("phone-id", "poster.png").await?;`,
    },
  },
]

const swift = {
  install: `// Package.swift
.package(url: "https://github.com/K0ST/Connekt.git",
         from: "${version}")
// Target dependencies
.product(name: "ConnektClient", package: "Connekt")`,
  send: `try await ConnektClient.channel("chat").send("Hello")`,
  request: `let reply = try await ConnektClient.channel("echo")
    .request("ping")
print(reply.text)`,
  stream: `let out = try await ConnektClient.channel("camera").openStream()
defer { out.close() }
for try await frame in jpegFrames {
    try await out.write(frame)
}`,
  file: `let inbox = ConnektClient.channel("assets").onFile { file in
    _ = try await file.save()
}`,
}

export const clients: Sdk[] = [
  {
    id: 'web', label: 'Web', icon: '#lu-globe', guide: '/sdks/web',
    snippets: {
      install: 'npm install @connekt/client',
      connect: hub => `import { ConnektClient } from "@connekt/client";

const url = ${hub === 'rust' ? `"ws://${address}/ws"` : 'prompt("Paste the Hub URL")'};
const client = await ConnektClient.connect({ lan: { url } });`,
      send: `await client.channel("chat").send("Hello");`,
      request: `const reply = await client.channel("echo")
  .request("ping");
console.log(reply.text);`,
      stream: `const out = client.channel("camera").openStream();
for await (const frame of jpegFrames) {
  await out.write(frame);
}
out.close();`,
      file: `const inbox = client.channel("assets")
  .onFile(file => file.save());`,
    },
  },
  {
    id: 'kotlin', label: 'Android', icon: '#si-android', guide: '/sdks/android',
    snippets: {
      install: `// app/build.gradle.kts
dependencies {
    debugImplementation("dev.mobra:connekt-client:${version}")
}`,
      connect: `import dev.mobra.connekt.ConnektClient

// Enable USB debugging and plug in your phone.
// The debug build connects on launch.`,
      send: `ConnektClient.channel("chat").send("Hello")`,
      request: `val reply = ConnektClient.channel("echo")
    .request("ping")
println(reply.text)`,
      stream: `ConnektClient.channel("camera").openStream().use { out ->
    jpegFrames.collect { frame -> out.write(frame) }
}`,
      file: `val inbox = ConnektClient.channel("assets").onFile {
    it.save()
}`,
    },
  },
  {
    id: 'ios', label: 'iOS', icon: '#si-apple', guide: '/sdks/ios',
    snippets: {
      ...swift,
      connect: `import ConnektClient

// Plug in your iPhone and trust the computer.
ConnektClient.start()`,
    },
  },
  {
    id: 'macos', label: 'macOS', icon: '#si-apple', guide: '/sdks/ios#macos',
    snippets: {
      ...swift,
      connect: hub => `import ConnektClient

${hub === 'rust' ? '' : '// Use the port printed by the Hub.\n'}ConnektClient.start {
    $0.transports = [.lan]
    $0.lan = LanConfig(url: "ws://${hub === 'rust' ? address : '127.0.0.1:12345'}/ws")
}`,
    },
  },
]

type LangId = Sdk['id']
const KEYWORDS: Record<LangId, string[]> = {
  kotlin: ['import', 'try', 'finally', 'val', 'var', 'fun', 'if', 'return', 'to'],
  ios: ['import', 'let', 'var', 'try', 'await', 'if', 'guard', 'else', 'for', 'in', 'defer', 'return'],
  macos: ['import', 'let', 'var', 'try', 'await', 'if', 'guard', 'else', 'for', 'in', 'defer', 'return'],
  web: ['import', 'from', 'try', 'finally', 'for', 'of', 'const', 'let', 'await', 'async', 'return', 'if'],
  ts: ['import', 'from', 'for', 'of', 'const', 'let', 'await', 'async', 'return', 'if'],
  python: ['import', 'from', 'lambda', 'with', 'as', 'def', 'if', 'return', 'for', 'in'],
  rust: ['use', 'if', 'else', 'return', 'break', 'while', 'let', 'mut', 'async', 'move', 'await'],
}

function escapeHtml(input: string): string {
  return input.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
}

export function highlightCode(code: string, lang: LangId): string {
  const comment = lang === 'python' ? '#[^\\n]*' : '\\/\\/[^\\n]*'
  const str =
    lang === 'kotlin'
      ? '"""[\\s\\S]*?"""|"(?:\\\\.|[^"\\\\])*"'
      : lang === 'ios' || lang === 'macos'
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
    else if (match[4]) out += '<wbr>.<span class="ck-tf">' + escapeHtml(match[0].slice(1)) + '</span>'
    else if (match[5]) out += '<span class="ck-tt">' + token + '</span>'
    else out += '<span class="ck-tn">' + token + '</span>'
    last = match.index + match[0].length
  }
  out += escapeHtml(code.slice(last))
  return out
}
