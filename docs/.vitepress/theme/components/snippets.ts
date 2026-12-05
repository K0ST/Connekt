// Code samples shown on the landing page. Keep this file pure ASCII.

export type Lang = 'kotlin' | 'swift' | 'ts' | 'python' | 'rust'
export type Primitive = 'message' | 'request' | 'stream'

export const LANGS: { id: Lang; label: string; file: string }[] = [
  { id: 'kotlin', label: 'Kotlin', file: 'MainActivity.kt' },
  { id: 'swift', label: 'Swift', file: 'AppDelegate.swift' },
  { id: 'ts', label: 'TypeScript', file: 'host.ts' },
  { id: 'python', label: 'Python', file: 'qa_rig.py' },
  { id: 'rust', label: 'Rust', file: 'main.rs' },
]

export const PRIMITIVES: {
  id: Primitive
  index: string
  title: string
  frames: string
  desc: string
}[] = [
  {
    id: 'message',
    index: '01',
    title: 'Message',
    frames: 'DATA 0x10',
    desc: 'Fire-and-forget text or bytes to one peer, a subset, or "*". The Hub fans out with zero payload copies.',
  },
  {
    id: 'request',
    index: '02',
    title: 'Request / Response',
    frames: 'REQ 0x11 / RESP 0x12',
    desc: 'Correlated async RPC with per-call timeouts and typed errors, callable in either direction.',
  },
  {
    id: 'stream',
    index: '03',
    title: 'Binary Stream',
    frames: 'STREAM_OPEN 0x20..0x22',
    desc: '0-RTT chunked streams with JSON meta, backpressure, multicast, and early reject() / cancel().',
  },
]

export const SNIPPETS: Record<Primitive, Record<Lang, string>> = {
  message: {
    kotlin: `// Fire-and-forget, routed to the PC by default
Connekt.channel("telemetry").post("""{"fps":60}""")

// Broadcast to every connected peer
Connekt.channel("sync").send("reload", to = Target.ALL)

Connekt.channel("commands").onMessage { msg ->
    println("\${msg.src}: \${msg.text}")
}`,
    swift: `// Fire-and-forget, routed to the PC by default
Connekt.channel("telemetry").post("{\\"fps\\":60}")

// Broadcast to every connected peer
try await Connekt.channel("sync").send("reload", to: Target.all)

Connekt.channel("commands").onMessage { msg in
    print("\\(msg.src): \\(msg.text)")
}`,
    ts: `const peers = await client.refreshPeers();
const targets = peers.slice(0, 2).map((p) => p.peer_id);

// Subset multicast, then broadcast
await client.channel("notice").send(targets, "group-sync");
await client.channel("notice").send(Target.ALL, "reload");

client.channel("network").onMessage((msg) => {
  console.log(msg.src, msg.text);
});`,
    python: `peers = client.refresh_peers()
targets = [p.peer_id for p in peers[:2]]

# Subset multicast, then broadcast
client.channel("notice").send(targets, "group-sync")
client.channel("notice").send(Target.ALL, "reload")

client.channel("network").on_message(
    lambda m: print(m.src, m.text)
)`,
    rust: `// Unicast to a single peer
hub.channel("notice").send(&peer.peer_id, "sync").await?;

hub.channel("telemetry").on_message(|msg| async move {
    println!("[{}] {}", msg.src, msg.payload.as_text());
}).await;`,
  },
  request: {
    kotlin: `// Ask the PC, suspend until it answers
val reply = Connekt.channel("echo").request("ping", timeoutMs = 5_000)

// Serve requests coming from the PC or other peers
Connekt.channel("device_info").onRequest { req ->
    Payload.of("""{"model":"\${Build.MODEL}"}""")
}`,
    swift: `// Ask the PC, await the answer
let reply = try await Connekt.channel("echo").request("ping", timeout: 5.0)
print(reply.text)

// Serve requests coming from the PC or other peers
Connekt.channel("device_info").onRequest { req in
    return Payload.of("{\\"ok\\":true}")
}`,
    ts: `// Strict 1-to-1 RPC with a timeout
const resp = await client.channel("echo").request(peerId, "hello", 5000);
console.log(resp.text);

// Handlers may return string | Uint8Array | Payload (or a Promise)
client.channel("host_info").onRequest(async (req) => {
  return JSON.stringify({ os: process.platform });
});`,
    python: `# Strict 1-to-1 RPC
resp = client.channel("echo").request(targets[0], "hello")
print(resp.text)

# Serve requests coming from devices
client.channel("host_info").on_request(
    lambda req: '{"host": "ci-runner-01"}'
)`,
    rust: `let resp = hub
    .channel("ping")
    .request(&peer.peer_id, "hello", Duration::from_secs(5))
    .await?;

hub.channel("echo").on_request(|req| async move {
    Ok(Payload::from(format!("echo:{}", req.payload.as_text())))
}).await;`,
  },
  stream: {
    kotlin: `Connekt.channel("files")
    .openStream(to = Target.PC, meta = mapOf("mime" to "image/png"))
    .use { stream -> stream.writeFrom(file.inputStream()) }

Connekt.channel("files").onStream { stream ->
    if (stream.meta["mime"] == "video/mp4") {
        stream.reject("video rejected")
        return@onStream
    }
    stream.collect { chunk -> handleBytes(chunk.bytes) }
}`,
    swift: `let out = try await Connekt.channel("files").openStream(
    to: Target.pc,
    meta: ["filename": "capture.png", "mime": "image/png"]
)
try await out.writeFrom(fileURL: fileURL)
out.close()

Connekt.channel("files").onStream { stream in
    if stream.meta["mime"] == "video/mp4" {
        stream.reject("unsupported")
    }
}`,
    ts: `const out = client.channel("files").openStream(targets, { mime: "image/png" });
await out.write(pngBytes); // auto-chunked into 64 KiB binary frames
out.close();

client.channel("files").onStream(async (stream) => {
  if (stream.meta.mime === "video/mp4") {
    stream.reject("video/mp4 rejected");
    return;
  }
  for await (const chunk of stream) processChunk(chunk.bytes);
});`,
    python: `with client.channel("files").open_stream(targets, {"mime": "image/png"}) as s:
    s.write(png_bytes)

def handle_file(stream):
    if stream.meta.get("mime") == "video/mp4":
        stream.reject("video/mp4 rejected")
        return
    for chunk in stream:
        process_chunk(chunk.bytes)

client.channel("files").on_stream(handle_file)`,
    rust: `let meta = StreamMeta::from([("mime".into(), "image/png".into())]);
let mut stream = hub
    .channel("files")
    .open_stream(&peer.peer_id, meta)
    .await?;

stream.write(png_bytes).await?;
stream.close().await?;`,
  },
}

export const INSTALLS: { id: string; label: string; cmd: string }[] = [
  { id: 'gradle', label: 'Android', cmd: 'debugImplementation("dev.mobra.connekt:connekt-sdk:0.1.0")' },
  { id: 'spm', label: 'iOS', cmd: '.package(url: "https://github.com/K0ST/Connekt.git", from: "0.1.0")' },
  { id: 'npm', label: 'npm', cmd: 'npm install @connekt/client' },
  { id: 'pip', label: 'pip', cmd: 'pip install connekt' },
  { id: 'cargo', label: 'cargo', cmd: 'cargo add connekt-core' },
]

const KEYWORDS: Record<Lang, string[]> = {
  kotlin: ['val', 'var', 'fun', 'if', 'return', 'class', 'object', 'import', 'to'],
  swift: ['let', 'var', 'func', 'if', 'return', 'try', 'await', 'in', 'import'],
  ts: ['const', 'let', 'await', 'async', 'return', 'if', 'for', 'of', 'import', 'from', 'new'],
  python: ['def', 'if', 'return', 'for', 'in', 'with', 'as', 'lambda', 'import', 'from'],
  rust: ['let', 'mut', 'async', 'move', 'await', 'if', 'fn', 'use', 'Ok'],
}

function esc(s: string): string {
  return s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
}

// Tiny, dependency-free highlighter tuned for the snippets above.
export function highlight(code: string, lang: Lang): string {
  const comment = lang === 'python' ? '#[^\\n]*' : '\\/\\/[^\\n]*'
  const str = lang === 'kotlin' ? '"""[\\s\\S]*?"""|"(?:\\\\.|[^"\\\\])*"' : '"(?:\\\\.|[^"\\\\])*"|\'(?:\\\\.|[^\'\\\\])*\''
  const kw = '\\b(?:' + KEYWORDS[lang].join('|') + ')\\b'
  const re = new RegExp(
    '(' + comment + ')|(' + str + ')|(' + kw + ')|(\\b[A-Z][A-Za-z0-9_]*\\b)|(\\b\\d[\\d_.]*\\b)|(\\b[a-z_][A-Za-z0-9_]*)(?=\\s*[(!{])',
    'g',
  )
  let out = ''
  let last = 0
  let m: RegExpExecArray | null
  while ((m = re.exec(code)) !== null) {
    out += esc(code.slice(last, m.index))
    const t = esc(m[0])
    if (m[1]) out += '<span class="t-c">' + t + '</span>'
    else if (m[2]) out += '<span class="t-s">' + t + '</span>'
    else if (m[3]) out += '<span class="t-k">' + t + '</span>'
    else if (m[4]) out += '<span class="t-t">' + t + '</span>'
    else if (m[5]) out += '<span class="t-n">' + t + '</span>'
    else out += '<span class="t-f">' + t + '</span>'
    last = m.index + m[0].length
  }
  out += esc(code.slice(last))
  return out
}
