export type LangId = 'kotlin' | 'swift' | 'ts' | 'python' | 'rust'
export type ActionId = 'send' | 'request' | 'stream'

export const ACTION_DEFS: { id: ActionId, label: string }[] = [
  { id: 'send', label: 'Message' },
  { id: 'request', label: 'Request' },
  { id: 'stream', label: 'File' },
]

export interface LangItem {
  id: LangId
  label: string
  icon: string
  platform?: string
  platformIcon?: string
  docsHref: string
  snippets: Record<ActionId, string>
}

export const LANG_ITEMS: LangItem[] = [
  {
    id: 'kotlin',
    label: 'Kotlin',
    platform: 'Android',
    platformIcon: '#si-android',
    icon: '#si-kotlin',
    docsHref: '/sdks/android',
    snippets: {
      send: 'Connekt.channel("chat").send("Hello from Android")',
      request: 'val reply = Connekt.channel("echo").request("ping")',
      stream: 'val out = Connekt.channel("files").openStream()\nout.write(fileBytes)\nout.close()',
    },
  },
  {
    id: 'swift',
    label: 'Swift',
    platform: 'iOS & macOS',
    platformIcon: '#si-apple',
    icon: '#si-swift',
    docsHref: '/sdks/ios',
    snippets: {
      send: 'try await Connekt.channel("chat").send("Hello from iOS")',
      request: 'let reply = try await Connekt.channel("echo").request("ping")',
      stream: 'let out = try await Connekt.channel("files").openStream()\ntry await out.writeFrom(fileURL: fileURL)\nout.close()',
    },
  },
  {
    id: 'ts',
    label: 'TypeScript',
    platform: 'TypeScript & Web',
    icon: '#si-typescript',
    docsHref: '/sdks/typescript',
    snippets: {
      send: 'await client.channel("chat").broadcast("Hello everyone")',
      request: 'const reply = await client.channel("echo").requestTo(peerId, "ping")',
      stream: 'const out = client.channel("files").openStream(peerId)\nawait out.write(fileBytes)\nout.close()',
    },
  },
  {
    id: 'python',
    label: 'Python',
    icon: '#si-python',
    docsHref: '/sdks/python',
    snippets: {
      send: 'client.channel("chat").broadcast("Hello everyone")',
      request: 'reply = client.channel("echo").request_to(peer_id, "ping")',
      stream: 'with client.channel("files").open_stream(peer_id) as out:\n    out.write(file_bytes)',
    },
  },
  {
    id: 'rust',
    label: 'Rust',
    icon: '#si-rust',
    docsHref: '/sdks/rust',
    snippets: {
      send: 'hub.channel("chat").broadcast("Hello everyone").await?;',
      request: 'let reply = hub.channel("echo")\n    .request_to(peer, "ping", timeout).await?;',
      stream: 'let out = hub.channel("files").open_stream(peer, meta).await?;\nout.write(bytes).await?;\nout.close().await?;',
    },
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
    else if (match[4]) out += '<wbr>.<span class="ck-tf">' + escapeHtml(match[0].slice(1)) + '</span>'
    else if (match[5]) out += '<span class="ck-tt">' + token + '</span>'
    else out += '<span class="ck-tn">' + token + '</span>'
    last = match.index + match[0].length
  }
  out += escapeHtml(code.slice(last))
  return out
}
