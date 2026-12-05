package dev.mobra.connekt.demo.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

private data class ApiEntry(
    val signature: String,
    val summary: String,
)

private data class ApiSection(
    val title: String,
    val subtitle: String,
    val entries: Map<Int, List<ApiEntry>>,
    val snippets: Map<Int, String>,
)

val API_LANG_WIRES = listOf("kotlin", "ts", "python", "rust")
private val API_LANG_LABELS = listOf("Kotlin", "TypeScript", "Python", "Rust")

private val API_SECTIONS = listOf(
    ApiSection(
        title = "1. Connection & Lifecycle",
        subtitle = "Initialize SDK, observe online peers, and enable LAN failover",
        entries = mapOf(
            0 to listOf(
                ApiEntry("Connekt.init(context) { ... }", "Initialize once in Application.onCreate() with USB & LAN config."),
                ApiEntry("Connekt.state / Connekt.peers", "StateFlows of live link status and every connected peer."),
                ApiEntry("Connekt.transports.connectLan(wsUrl)", "Attach optional LAN WebSocket for seamless USB-unplug failover."),
            ),
            1 to listOf(
                ApiEntry("const client = await connectSidecar()", "Spawn managed connekt-daemon on an ephemeral port and connect."),
                ApiEntry("await client.peers()", "Snapshot all online peers with name, model, and active links."),
                ApiEntry("client.onPeersChanged(cb)", "Subscribe to peer online, offline, and transport switch events."),
            ),
            2 to listOf(
                ApiEntry("client = connect_sidecar()", "Spawn managed connekt-daemon and return a ready ConnektClient."),
                ApiEntry("client.peers()", "List online PeerInfo objects across USB and LAN."),
                ApiEntry("client.on_peers_changed(cb)", "Register callback for live peer join, leave, and link failover."),
            ),
            3 to listOf(
                ApiEntry("Hub::builder().enable_adb(19527).build()", "Start embedded Hub with USB ADB reverse and LAN WebSocket."),
                ApiEntry("hub.peers().await", "Snapshot every connected peer and its active transports."),
                ApiEntry("hub.subscribe_events()", "Broadcast stream of PeerOnline / PeerUpdated / PeerOffline."),
            ),
        ),
        snippets = mapOf(
            0 to """// Application.onCreate()
Connekt.init(this) {
    enableAdb = true
    adbReversePort = 19527
    appName = "Luna"
}

val peers = Connekt.peers.value""",
            1 to """import { connectSidecar } from "@connekt/client";

const client = await connectSidecar();
const peers = await client.peers();
console.log(peers.map((p) => p.appName));""",
            2 to """from connekt import connect_sidecar

with connect_sidecar() as client:
    peers = client.peers()
    print([p.app_name for p in peers])""",
            3 to """// Embedded Rust Hub
let hub = Hub::builder()
    .enable_adb(19527)
    .build()
    .await?;
println!("online: {}", hub.peers().await.len());""",
        ),
    ),
    ApiSection(
        title = "2. Messaging (Send & Subscribe)",
        subtitle = "Unidirectional text/binary delivery with cancellable subscriptions",
        entries = mapOf(
            0 to listOf(
                ApiEntry("channel(ch).send(payload, to = Target.PC)", "Suspend send of UTF-8 text or ByteArray to any target."),
                ApiEntry("channel(ch).post(payload, to = Target.ALL)", "Non-blocking fire-and-forget post for high-rate events."),
                ApiEntry("channel(ch).onMessage { msg -> ... }", "Subscribe to a channel; call sub.cancel() to unsubscribe."),
            ),
            1 to listOf(
                ApiEntry("client.channel(ch).send(payload, { to })", "Send text or Uint8Array to one peer, list, or Target.ALL."),
                ApiEntry("client.channel(ch).onMessage(cb)", "Subscribe to incoming channel messages."),
                ApiEntry("sub.cancel()", "Unsubscribe immediately and release handler resources."),
            ),
            2 to listOf(
                ApiEntry("client.channel(ch).send(payload, to=...)", "Send str or bytes to one peer, list, or Target.ALL."),
                ApiEntry("client.channel(ch).on_message(cb)", "Subscribe to a channel; returns cancellable Subscription."),
                ApiEntry("sub.cancel()", "Stop receiving messages on this subscription."),
            ),
            3 to listOf(
                ApiEntry("hub.channel(ch).send(dst, bytes).await", "Send raw bytes or UTF-8 payload to a peer or broadcast."),
                ApiEntry("hub.channel(ch).on_message(handler)", "Register async listener for incoming channel messages."),
                ApiEntry("sub.cancel()", "Drop or cancel subscription handle."),
            ),
        ),
        snippets = mapOf(
            0 to """// Subscribe & broadcast
val sub = Connekt.channel("chat").onMessage { msg ->
    println("${'$'}{msg.src}: ${'$'}{msg.text}")
}

Connekt.channel("chat").send("hello", to = Target.ALL)
sub.cancel()""",
            1 to """// Subscribe & broadcast
const sub = client.channel("chat").onMessage((msg) => {
  console.log(msg.src, msg.text);
});

await client.channel("chat").send("hello", { to: Target.ALL });
sub.cancel();""",
            2 to """# Subscribe & broadcast
sub = client.channel("chat").on_message(
    lambda m: print(m.src, m.text)
)
client.channel("chat").send("hello", to=Target.ALL)
sub.cancel()""",
            3 to """// Broadcast message to all peers
hub.channel("chat")
    .send(Target::All, b"hello")
    .await?;""",
        ),
    ),
    ApiSection(
        title = "3. Request / Reply RPC",
        subtitle = "Multiplexed bidirectional RPC with timeouts and typed errors",
        entries = mapOf(
            0 to listOf(
                ApiEntry("channel(ch).request(data, to, timeoutMs)", "Bidirectional RPC returning Payload with automatic timeout."),
                ApiEntry("channel(ch).onRequest { req -> Payload }", "Serve RPC calls; thrown errors return structured ERR."),
            ),
            1 to listOf(
                ApiEntry("client.channel(ch).request(data, { to, timeoutMs })", "Await Payload reply (.text, .bytes, .json())."),
                ApiEntry("client.channel(ch).onRequest(async (req) => ...)", "Serve PC-side RPC handlers callable from Android."),
            ),
            2 to listOf(
                ApiEntry("client.channel(ch).request(data, to, timeout=...)", "Synchronous RPC returning Payload (.text / .bytes / .json())."),
                ApiEntry("client.channel(ch).on_request(handler)", "Register PC-side RPC handler callable from Android."),
            ),
            3 to listOf(
                ApiEntry("hub.channel(ch).request(peer, bytes, timeout).await", "Issue multiplexed RPC with automatic req_id correlation."),
                ApiEntry("hub.channel(ch).on_request(handler)", "Handle incoming peer RPC calls directly in Rust."),
            ),
        ),
        snippets = mapOf(
            0 to """// Register handler & invoke RPC
Connekt.channel("echo").onRequest { req ->
    Payload.of("echo:${'$'}{req.text}")
}

val reply = Connekt.channel("echo")
    .request("ping", to = Target.PC, timeoutMs = 3000)""",
            1 to """// Call Android RPC handler from PC
const reply = await client.channel("echo").request("ping", {
  to: peerId,
  timeoutMs: 3000,
});
console.log(reply.text);""",
            2 to """# Call Android RPC handler from Python
reply = client.channel("echo").request(
    "ping", to=peer_id, timeout=3.0
)
print(reply.text)""",
            3 to """// Call peer RPC from Rust Hub
let reply = hub.channel("echo")
    .request(peer_id, b"ping", Duration::from_secs(3))
    .await?;""",
        ),
    ),
    ApiSection(
        title = "4. Binary Streaming",
        subtitle = "Zero-JSON 64 KiB raw binary chunks with metadata and early reject",
        entries = mapOf(
            0 to listOf(
                ApiEntry("channel(ch).openStream(to, meta)", "Open zero-JSON binary stream to one peer, list, or Target.ALL."),
                ApiEntry("channel(ch).onStream { stream -> ... }", "Read stream.meta once on OPEN, then collect stream.chunks."),
                ApiEntry("stream.reject(reason)", "Abort unwanted stream early by metadata."),
            ),
            1 to listOf(
                ApiEntry("client.channel(ch).openStream({ to, meta })", "Write raw binary chunks with flow control and EOF close."),
                ApiEntry("client.channel(ch).onStream(async (s) => ...)", "Async-iterate incoming chunks in O(1) memory."),
                ApiEntry("stream.reject(reason)", "Close stream early with STREAM_REJECTED."),
            ),
            2 to listOf(
                ApiEntry("with client.channel(ch).open_stream(to, meta) as s:", "Context-managed writer that auto-closes with EOF."),
                ApiEntry("client.channel(ch).on_stream(handler)", "Iterate chunk bytes lazily as they arrive."),
                ApiEntry("stream.reject(reason)", "Reject unwanted stream immediately by metadata."),
            ),
            3 to listOf(
                ApiEntry("hub.channel(ch).open_stream(dst, meta).await", "Open outbound binary stream with 64 KiB chunking."),
                ApiEntry("hub.channel(ch).on_stream(handler)", "Receive zero-JSON binary chunks with backpressure."),
                ApiEntry("stream.reject(code, msg).await", "Abort incoming stream early with typed protocol error."),
            ),
        ),
        snippets = mapOf(
            0 to """// Stream binary file or live frames
val meta = mapOf("filename" to "video.mp4", "mime" to "video/mp4")
Connekt.channel("file_drop")
    .openStream(to = Target.ALL, meta = meta)
    .use { out ->
        out.write(chunkBytes)
    }""",
            1 to """// Stream binary chunks to all peers
const s = await client.channel("file_drop").openStream({
  to: Target.ALL,
  meta: { filename: "video.mp4" },
});
await s.write(chunkBytes);
await s.close();""",
            2 to """# Stream binary chunks from Python
meta = {"filename": "video.mp4"}
with client.channel("file_drop").open_stream(Target.ALL, meta=meta) as s:
    s.write(chunk_bytes)""",
            3 to """// Stream binary chunks from Rust Hub
let mut s = hub.channel("file_drop")
    .open_stream(Target::All, meta)
    .await?;
s.write(&chunk_bytes).await?;
s.close().await?;""",
        ),
    ),
    ApiSection(
        title = "5. Routing & Targets",
        subtitle = "Unicast, selective multicast, and broadcast with one uniform API",
        entries = mapOf(
            0 to listOf(
                ApiEntry("Target.PC / Target.ALL", "Address PC Hub directly or broadcast to every connected peer."),
                ApiEntry("to = listOf(peerA, peerB)", "Multicast fan-out to an exact subset of peers in one call."),
            ),
            1 to listOf(
                ApiEntry("to: peerId / Target.ALL", "Unicast to one Android instance or broadcast to all."),
                ApiEntry("to: [peerA, peerB]", "Selective multicast fan-out to chosen devices."),
            ),
            2 to listOf(
                ApiEntry("to=peer_id / Target.ALL", "Direct unicast or hub-wide broadcast."),
                ApiEntry("to=[peer_a, peer_b]", "Selective multicast fan-out without duplicate work."),
            ),
            3 to listOf(
                ApiEntry("Target::Peer(id) / Target::All", "Direct unicast over preferred active transport or broadcast."),
                ApiEntry("Target::Peers(vec![a, b])", "Hub-side multicast fan-out."),
            ),
        ),
        snippets = mapOf(
            0 to """// Unicast, Multicast, or Broadcast
Connekt.channel("chat").send("one", to = peerA)
Connekt.channel("chat").send("two", to = listOf(peerA, peerB))
Connekt.channel("chat").send("all", to = Target.ALL)""",
            1 to """// Unicast, Multicast, or Broadcast
await client.channel("chat").send("one", { to: peerA });
await client.channel("chat").send("two", { to: [peerA, peerB] });
await client.channel("chat").send("all", { to: Target.ALL });""",
            2 to """# Unicast, Multicast, or Broadcast
client.channel("chat").send("one", to=peer_a)
client.channel("chat").send("two", to=[peer_a, peer_b])
client.channel("chat").send("all", to=Target.ALL)""",
            3 to """// Selective multicast fan-out
hub.channel("chat")
    .send(Target::Peers(vec![peer_a, peer_b]), b"two")
    .await?;""",
        ),
    ),
)

private val SYNTAX_TOKEN_REGEX = Regex(
    """(//[^\n]*|#[^\n]*)|("(?:\\.|[^"\\])*")|\b(val|var|fun|const|let|await|async|import|from|with|as|def|lambda|mut|use|return|true|false)\b|\b(Connekt|Target|Payload|Hub|Duration|PeerInfo|Subscription)\b|(\.[a-zA-Z_][a-zA-Z0-9_]*)\b""",
)

@Composable
private fun highlightCode(code: String, isDark: Boolean): AnnotatedString {
    val commentColor = if (isDark) Color(0xFF6E6E79) else Color(0xFF82828E)
    val stringColor = if (isDark) Color(0xFF4ADE80) else Color(0xFF15803D)
    val keywordColor = if (isDark) Color(0xFFC084FC) else Color(0xFF7C3AED)
    val typeColor = if (isDark) Color(0xFFFF8A5B) else Color(0xFFC2410C)
    val methodColor = if (isDark) Color(0xFF60A5FA) else Color(0xFF2563EB)
    val baseColor = if (isDark) Color(0xFFEAEAF0) else Color(0xFF18181B)

    return remember(code, isDark) {
        buildAnnotatedString {
            append(code)
            addStyle(SpanStyle(color = baseColor), 0, code.length)
            SYNTAX_TOKEN_REGEX.findAll(code).forEach { m ->
                val style = when {
                    m.groups[1] != null -> SpanStyle(color = commentColor)
                    m.groups[2] != null -> SpanStyle(color = stringColor)
                    m.groups[3] != null -> SpanStyle(color = keywordColor, fontWeight = FontWeight.Medium)
                    m.groups[4] != null -> SpanStyle(color = typeColor, fontWeight = FontWeight.Medium)
                    m.groups[5] != null -> SpanStyle(color = methodColor)
                    else -> null
                }
                if (style != null) {
                    addStyle(style, m.range.first, m.range.last + 1)
                }
            }
        }
    }
}

@Composable
fun PlaygroundTab(
    langIndex: Int,
    onSelectLang: (Int) -> Unit,
    onNotify: (String) -> Unit,
) {
    val c = ConnektTheme.colors
    val clipboard = LocalClipboardManager.current
    val safeLang = langIndex.coerceIn(0, API_LANG_LABELS.lastIndex)

    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 28.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        item {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text("SDK API Reference", style = ConnektType.title, color = c.text1)
                Text(
                    text = "Channel-based API shared across Android, TypeScript, Python, and Rust.",
                    style = ConnektType.bodySm,
                    color = c.text2,
                )
                Segmented(
                    options = listOf("Kotlin", "TS", "Python", "Rust"),
                    selectedIndex = safeLang,
                    onSelect = onSelectLang,
                    mono = true,
                )
            }
        }

        // All sections expanded directly with clean code blocks + syntax highlighting.
        items(API_SECTIONS) { section ->
            AppCard(contentPadding = PaddingValues(16.dp)) {
                Text(section.title, style = ConnektType.heading, color = c.text1)
                Text(section.subtitle, style = ConnektType.bodySm, color = c.text2)

                Column(
                    modifier = Modifier.padding(top = 12.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    section.entries[safeLang].orEmpty().forEach { entry ->
                        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Box(
                                modifier = Modifier
                                    .clip(RoundedCornerShape(6.dp))
                                    .background(c.accentSubtle)
                                    .padding(horizontal = 8.dp, vertical = 4.dp),
                            ) {
                                Text(
                                    text = entry.signature,
                                    style = ConnektType.monoXs.copy(fontWeight = FontWeight.Medium),
                                    color = c.accentText,
                                )
                            }
                            Text(entry.summary, style = ConnektType.bodySm, color = c.text2)
                        }
                    }

                    val snippet = section.snippets[safeLang].orEmpty()
                    if (snippet.isNotEmpty()) {
                        val codeBg = if (c.isDark) Color(0xFF0A0A0C) else Color(0xFFF6F6F9)
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(10.dp))
                                .background(codeBg)
                                .border(1.dp, c.border, RoundedCornerShape(10.dp)),
                        ) {
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .background(c.surface2)
                                    .padding(horizontal = 12.dp, vertical = 7.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Text(API_LANG_LABELS[safeLang], style = ConnektType.tag, color = c.text3)
                                Spacer(Modifier.weight(1f))
                                Row(
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(6.dp))
                                        .background(c.surface)
                                        .border(1.dp, c.border, RoundedCornerShape(6.dp))
                                        .clickable {
                                            clipboard.setText(AnnotatedString(snippet))
                                            onNotify("Copied ${API_LANG_LABELS[safeLang]} snippet")
                                        }
                                        .padding(horizontal = 8.dp, vertical = 4.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                                ) {
                                    LcIcon(Icons.Copy, tint = c.text2, size = 12.dp)
                                    Text("Copy", style = ConnektType.caption, color = c.text2)
                                }
                            }
                            Divider()
                            Box(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .horizontalScroll(rememberScrollState())
                                    .padding(14.dp),
                            ) {
                                Text(
                                    text = highlightCode(snippet, c.isDark),
                                    style = ConnektType.monoXs.copy(fontSize = 12.sp, lineHeight = 19.sp),
                                    softWrap = false,
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}
