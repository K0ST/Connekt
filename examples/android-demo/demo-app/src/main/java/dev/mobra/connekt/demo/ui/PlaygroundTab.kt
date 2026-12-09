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
        subtitle = "Create a Hub in a desktop app or connect a Client from a phone or browser",
        entries = mapOf(
            0 to listOf(
                ApiEntry("ConnektClient.init(context) { ... }", "Android connects automatically. Call init in Application.onCreate() to customize the connection."),
                ApiEntry("ConnektClient.state / ConnektClient.peers", "Follow the connection status and list of connected apps."),
                ApiEntry("ConnektClient.transports.connectLan(wsUrl)", "Attach optional LAN WebSocket link for USB failover."),
            ),
            1 to listOf(
                ApiEntry("await ConnektHub.create()", "Create a Hub in the Node.js app with @connekt/hub."),
                ApiEntry("hub.clients / await hub.waitForClient()", "List online Clients or wait for a matching app or tab."),
                ApiEntry("await ConnektClient.connect({ lan: { url } })", "Join the Hub from a browser with @connekt/client."),
                ApiEntry("await hub.close()", "Close the Hub when the app exits."),
            ),
            2 to listOf(
                ApiEntry("with ConnektHub.create() as hub:", "Create a Hub for this Python application."),
                ApiEntry("hub.clients / hub.wait_for_client()", "List online Clients or wait for a matching app or tab."),
            ),
            3 to listOf(
                ApiEntry("ConnektHub::create().await?", "Start an embedded Hub for Android and iOS over USB."),
                ApiEntry("hub.list_peers().await", "Includes reconnecting devices. Check transports before choosing a device."),
                ApiEntry("hub.subscribe_events() / hub.close().await", "Observe PeerOnline/Updated/Offline events and drain cleanly on shutdown."),
            ),
        ),
        snippets = mapOf(
            0 to """import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.Payload
import dev.mobra.connekt.Target

// Application.onCreate()
ConnektClient.init(this) {
    appName = "Luna"
}

val peers = ConnektClient.peers.value""",
            1 to """import { ConnektHub, Target } from "@connekt/hub";

const hub = await ConnektHub.create();
try {
  const client = await hub.waitForClient();
  console.log(client.appName);
  // Run the following examples here.
} finally {
  await hub.close();
}""",
            2 to """from connekt_hub import ConnektHub, Target

with ConnektHub.create() as hub:
    client = hub.wait_for_client()
    print(client.app_name)
    # Run the following examples inside this block.""",
            3 to """use connekt_hub::ConnektHub;

let hub = ConnektHub::create().await?;
println!("Known devices: {}", hub.list_peers().await.len());""",
        ),
    ),
    ApiSection(
        title = "2. Messaging (Send & Subscribe)",
        subtitle = "Send a message or listen for new ones on a channel",
        entries = mapOf(
            0 to listOf(
                ApiEntry("channel(ch).send(data)", "Send to the PC."),
                ApiEntry("channel(ch).sendTo(to, data)", "Send to one Client or a list of Client IDs."),
                ApiEntry("channel(ch).broadcast(data)", "Send to everyone."),
                ApiEntry("channel(ch).post(data) / postTo(to, data)", "Return immediately. False means the message was not queued."),
                ApiEntry("channel(ch).onMessage { msg -> ... }", "Subscribe to a named channel; call sub.cancel() to unsubscribe."),
            ),
            1 to listOf(
                ApiEntry("await hub.channel(ch).sendTo(to, data)", "Send to one Client or a list of Client IDs."),
                ApiEntry("await hub.channel(ch).broadcast(data)", "Send to all devices. Returns the number queued."),
                ApiEntry("hub.channel(ch).onMessage(cb)", "Subscribe to incoming messages (isolated per listener); returns Subscription."),
                ApiEntry("sub.cancel()", "Unsubscribe immediately and release the listener."),
            ),
            2 to listOf(
                ApiEntry("hub.channel(ch).send_to(to, data)", "Send to one Client or a list of Client IDs."),
                ApiEntry("hub.channel(ch).broadcast(data)", "Send to all devices. Returns the number queued."),
                ApiEntry("hub.channel(ch).on_message(cb)", "Subscribe to incoming messages; returns cancellable Subscription."),
                ApiEntry("sub.cancel()", "Cancel subscription cleanly."),
            ),
            3 to listOf(
                ApiEntry("hub.channel(ch).send_to(to, data).await?", "Send to one Client or a list of Client IDs."),
                ApiEntry("hub.channel(ch).broadcast(data).await?", "Send to all devices. Returns the number queued."),
                ApiEntry("hub.channel(ch).on_message(handler).await", "Add a message listener. Listeners run in order on each channel."),
                ApiEntry("hub.clear_message_handlers(ch).await", "Remove all message listeners for this channel."),
            ),
        ),
        snippets = mapOf(
            0 to """// Subscribe & broadcast
val sub = ConnektClient.channel("chat").onMessage { msg ->
    println("${'$'}{msg.src}: ${'$'}{msg.text}")
}

ConnektClient.channel("chat").broadcast("hello")
// Call sub.cancel() when you stop listening.""",
            1 to """const chat = hub.channel("chat");
const sub = chat.onMessage(msg => console.log(msg.src, msg.text));
await chat.broadcast("hello");
// Call sub.cancel() when you stop listening.""",
            2 to """chat = hub.channel("chat")
sub = chat.on_message(lambda m: print(m.src, m.text))
chat.broadcast("hello")
# Call sub.cancel() when you stop listening.""",
            3 to """hub.channel("chat").on_message(|msg| {
    println!("{}: {:?}", msg.src, msg.payload);
}).await;
hub.channel("chat").broadcast("hello").await?;""",
        ),
    ),
    ApiSection(
        title = "3. Request / Reply RPC",
        subtitle = "Ask one device for a reply and set a time limit",
        entries = mapOf(
            0 to listOf(
                ApiEntry("channel(ch).request(data)", "Ask the PC for a reply."),
                ApiEntry("channel(ch).requestTo(to, data, timeoutMs = 5_000)", "Ask one device for a reply."),
                ApiEntry("channel(ch).onRequest { req -> Payload }", "Register RPC handler; thrown exceptions return structured ERR."),
            ),
            1 to listOf(
                ApiEntry("await hub.channel(ch).requestTo(to, data, timeoutMs?)", "Await Payload reply with .text, .bytes, and .json() helpers."),
                ApiEntry("hub.channel(ch).onRequest(async (req) => ...)", "Reply to a request from a connected Client."),
            ),
            2 to listOf(
                ApiEntry("hub.channel(ch).request_to(to, data, timeout_ms=3000)", "Synchronous RPC returning Payload (.text / .bytes / .json())."),
                ApiEntry("hub.channel(ch).on_request(handler)", "Reply to a request from a connected Client."),
            ),
            3 to listOf(
                ApiEntry("hub.channel(ch).request_to(peer_id, bytes, Duration::from_secs(3)).await?", "Multiplexed RPC returning Bytes with automatic req_id correlation."),
                ApiEntry("hub.channel(ch).on_request(handler).await", "Reply to requests in Rust."),
            ),
        ),
        snippets = mapOf(
            0 to """// Enable demo replies on the PC before calling echo.
ConnektClient.channel("echo").onRequest { req ->
    Payload.of("echo:${'$'}{req.text}")
}

val reply = ConnektClient.channel("echo")
    .requestTo(Target.PC, "ping", timeoutMs = 3000)
println(reply.text)""",
            1 to """const reply = await client.channel("echo").request("ping", 3000);
console.log(reply.text);""",
            2 to """reply = client.channel("echo").request("ping", timeout_ms=3000)
print(reply.text)""",
            3 to """use std::time::Duration;

let peer = hub.list_peers().await.into_iter()
    .find(|p| !p.transports.is_empty())
    .ok_or("Connect a device first")?;
let reply = hub.channel("echo")
    .request_to(&peer.peer_id, "ping", Duration::from_secs(3))
    .await?;
println!("{reply:?}");""",
        ),
    ),
    ApiSection(
        title = "4. Binary Streaming",
        subtitle = "Send files in chunks and reject unwanted transfers before reading them",
        entries = mapOf(
            0 to listOf(
                ApiEntry("channel(ch).openStream(to, meta)", "Send a stream to one Client, a list of Clients or Target.ALL."),
                ApiEntry("channel(ch).onStream { stream -> stream.chunks.collect { ... } }", "Inspect stream.meta once on OPEN, then collect stream.chunks."),
                ApiEntry("stream.reject(reason) / stream.cancel(reason)", "Early-reject by metadata or abort active transfer cleanly."),
            ),
            1 to listOf(
                ApiEntry("const out = hub.channel(ch).openStream(to, meta?)", "Open a writer. If tryWrite returns false, it queued no bytes."),
                ApiEntry("hub.channel(ch).onStream(async (stream) => ...)", "Async-iterate chunks with 16 MiB / 4096-chunk bounded receive buffer."),
                ApiEntry("stream.reject(reason) / stream.cancel(reason)", "Abort incoming stream early based on metadata or consumer stop."),
            ),
            2 to listOf(
                ApiEntry("with hub.channel(ch).open_stream(to, meta) as s:", "Context-managed writer that sends EOF cleanly on exit."),
                ApiEntry("hub.channel(ch).on_stream(handler)", "Iterate raw chunk Payloads lazily (isolated 16 MiB / 256-chunk buffer per stream)."),
                ApiEntry("stream.reject(reason) / stream.cancel(reason)", "Reject or cancel incoming stream without blocking other streams or RPCs."),
            ),
            3 to listOf(
                ApiEntry("hub.channel(ch).open_stream(dst, meta).await?", "Open cancel-safe outbound binary stream with 64 KiB auto-chunking."),
                ApiEntry("hub.channel(ch).on_stream(handler).await", "Receive zero-JSON binary chunks with bounded backpressure."),
                ApiEntry("stream.reject(reason).await", "Decline an incoming stream and send the reason to the sender."),
            ),
        ),
        snippets = mapOf(
            0 to """val meta = mapOf("filename" to "hello.txt", "size" to "5")
val out = ConnektClient.channel("file_drop")
    .openStream(to = Target.ALL, meta = meta)
try {
    out.write("hello")
    out.close()
} catch (error: Throwable) {
    out.abort()
    throw error
}""",
            1 to """const out = hub.channel("file_drop").openStream(Target.ALL, {
  filename: "hello.txt", size: "5"
});
try {
  await out.write("hello");
  out.close();
} catch (error) {
  out.abort("Upload failed");
  throw error;
}""",
            2 to """meta = {"filename": "hello.txt", "size": "5"}
with hub.channel("file_drop").open_stream(Target.ALL, meta) as out:
    out.write(b"hello")""",
            3 to """let meta = connekt_hub::StreamMeta::from([
    ("filename".into(), "hello.txt".into()),
    ("size".into(), "5".into()),
]);
let out = hub.channel("file_drop").open_stream("*", meta).await?;
out.write("hello").await?;
out.close().await?;""",
        ),
    ),
    ApiSection(
        title = "5. Routing & Targets",
        subtitle = "Send to one Client, selected Clients or everyone",
        entries = mapOf(
            0 to listOf(
                ApiEntry("Target.PC / Target.ALL", "Use send(data) for the PC and broadcast(data) for everyone."),
                ApiEntry("sendTo(listOf(peerA, peerB), data)", "Send one message to the selected devices."),
            ),
            1 to listOf(
                ApiEntry("client.id / Target.ALL", "Use sendTo(id, data) for one Client or broadcast(data) for everyone."),
                ApiEntry("[peerA, peerB]", "Send to selected Clients."),
            ),
            2 to listOf(
                ApiEntry("client.id / Target.ALL", "Use send_to(id, data) for one Client or broadcast(data) for everyone."),
                ApiEntry("[peer_a, peer_b]", "Send to selected Clients."),
            ),
            3 to listOf(
                ApiEntry("peer_id / \"*\"", "Send to one device or broadcast to all."),
                ApiEntry("vec![peer_a, peer_b]", "Send to a list of Client IDs."),
            ),
        ),
        snippets = mapOf(
            0 to """val chat = ConnektClient.channel("chat")
val ids = ConnektClient.peers.value.filter {
    it.peerId != ConnektClient.peerId && it.transports.isNotEmpty()
}.map { it.peerId }
if (ids.size >= 2) {
    chat.sendTo(ids[0], "one")
    chat.sendTo(listOf(ids[0], ids[1]), "two")
}
chat.broadcast("all")""",
            1 to """const ids = hub.clients.map(c => c.id);
if (ids.length < 2) throw new Error("Connect two devices first");
await hub.channel("chat").sendTo(ids[0], "one");
await hub.channel("chat").sendTo(ids.slice(0, 2), "two");
await hub.channel("chat").broadcast("all");""",
            2 to """ids = [c.id for c in hub.clients]
if len(ids) < 2:
    raise RuntimeError("Connect two devices first")
hub.channel("chat").send_to(ids[0], "one")
hub.channel("chat").send_to(ids[:2], "two")
hub.channel("chat").broadcast("all")""",
            3 to """let ids: Vec<String> = hub.list_peers().await.into_iter()
    .filter(|p| !p.transports.is_empty())
    .map(|p| p.peer_id).take(2).collect();
if ids.len() == 2 {
    let chat = hub.channel("chat");
    chat.send_to(&ids[0], "one").await?;
    chat.send_to(ids, "two").await?;
    chat.broadcast("all").await?;
}""",
        ),
    ),
)

private val SYNTAX_TOKEN_REGEX = Regex(
    """(//[^\n]*|#[^\n]*)|("(?:\\.|[^"\\])*")|\b(val|var|fun|const|let|await|async|import|from|with|as|def|lambda|mut|use|return|true|false)\b|\b(ConnektClient|ConnektHub|Target|Payload|Duration|PeerInfo|Subscription)\b|(\.[a-zA-Z_][a-zA-Z0-9_]*)\b""",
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
                    text = "Mobile and web apps connect as Clients. Node.js, Python and Rust apps host the Hub.",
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
